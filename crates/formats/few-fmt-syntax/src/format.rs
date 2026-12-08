//! The format that shows source code and markup with syntax highlighting.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use few_doc::Document;
use few_fmt_text::open_text;
use few_format::{
    Confidence, Format, Input, OpenCx, OpenError, PROBE_LEN, Probe,
    stream_head,
};

use crate::{Language, SyntaxAssets, SyntaxStyler, global};

/// Shows files of a known language highlighted.
#[derive(Clone, Debug)]
pub struct SyntaxFormat {
    /// A language that every file is shown as, when it exists; `None` finds
    /// the language of each file from its name or first line.
    language: Option<String>,
    /// The name of the syntax theme the colours come from.
    theme: String,
}

impl Default for SyntaxFormat {
    /// Each file's own language, in the `ansi` theme.
    fn default() -> Self {
        Self::new(None, "ansi")
    }
}

impl SyntaxFormat {
    /// A format showing every file as `language` (if it names a language;
    /// else each file as its own), coloured by the syntax theme `theme`.
    /// Names ignore case.
    #[must_use]
    pub fn new(language: Option<String>, theme: impl Into<String>) -> Self {
        Self {
            language,
            theme: theme.into(),
        }
    }

    /// The name of the syntax theme the colours come from, as given.
    #[must_use]
    pub fn theme(&self) -> &str {
        &self.theme
    }

    /// The language every file is shown as, as named (`-l`), when one is.
    #[must_use]
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// The language of the file at `path` whose first bytes are `head`: the
    /// forced one, else the one its name or first line tell; `None` when it
    /// has none (it is plain text).
    #[must_use]
    pub fn language_of(
        &self,
        path: Option<&Path>,
        head: &[u8],
    ) -> Option<&'static str> {
        let assets = global().get_or_init(SyntaxAssets::load);
        self.forced(assets)
            .or_else(|| assets.find(path, head, None))
            .map(|language| language.name())
    }

    /// The forced language, when there is one and it exists.
    fn forced<'a>(&self, assets: &'a SyntaxAssets) -> Option<Language<'a>> {
        self.language
            .as_deref()
            .and_then(|name| assets.language(name))
    }
}

impl Format for SyntaxFormat {
    fn name(&self) -> &'static str {
        "syntax"
    }

    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        let assets = global().get_or_init(SyntaxAssets::load);
        if self.forced(assets).is_some() {
            return Some(Confidence::Magic);
        }
        // Without the first line, only the file name can have decided.
        if assets.find(probe.path, &[], None).is_some() {
            Some(Confidence::Extension)
        } else {
            assets.find(None, probe.head, None)?;
            Some(Confidence::FirstLine)
        }
    }

    fn open(
        &self,
        input: Input,
        cx: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let assets = global().get_or_init(SyntaxAssets::load);
        let language = match &input {
            Input::File(path) => {
                // The file name usually decides; only otherwise is the first
                // line needed.
                let named = self
                    .forced(assets)
                    .or_else(|| assets.find(Some(path), &[], None));
                match named {
                    Some(language) => language,
                    None => {
                        let mut head = Vec::new();
                        File::open(path)
                            .and_then(|file| {
                                file.take(PROBE_LEN as u64)
                                    .read_to_end(&mut head)
                            })
                            .map_err(|source| OpenError::Io {
                                path: path.clone(),
                                source,
                            })?;
                        let head = cx.encoding.text_head(&head);
                        assets
                            .find(None, &head, None)
                            .ok_or(OpenError::NoFormat)?
                    }
                }
            }
            Input::Stream { store, name, hint } => {
                // A forced language, else the name hint's (a compressed
                // file's name less its suffix), else the first line.
                let named = self
                    .forced(assets)
                    .or_else(|| assets.find(hint.as_deref(), &[], None));
                match named {
                    Some(language) => language,
                    None => {
                        let head =
                            stream_head(&**store).map_err(|source| {
                                OpenError::from_stream(name, source)
                            })?;
                        let head = cx.encoding.text_head(&head);
                        assets
                            .find(None, &head, None)
                            .ok_or(OpenError::NoFormat)?
                    }
                }
            }
        };
        let store = input.into_store()?;
        let theme = assets
            .syntax_theme(&self.theme)
            .ok_or(OpenError::NoFormat)?;
        let styler = SyntaxStyler::new(assets, language, theme);
        Ok(open_text(store, styler, cx.encoding))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use few_doc::{BlockId, Document, StyledLine, Styler};
    use few_fmt_text::TextFormat;
    use few_format::{Confidence, Format, Input, OpenCx, Probe, Registry};

    use super::*;

    struct Temp(PathBuf);

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A file called `name` (in a directory of its own) holding `data`.
    fn temp(name: &str, data: &[u8]) -> Temp {
        let dir = std::env::temp_dir()
            .join(format!("few-fmt-syntax-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        Temp(path)
    }

    /// How sure `format` is of `file` starting with `head`, and the name of
    /// the format a registry of it and plain text picks.
    fn detected_by(
        format: &SyntaxFormat,
        file: &Temp,
        head: &[u8],
    ) -> (Option<Confidence>, Option<&'static str>) {
        let probe = Probe {
            path: Some(&file.0),
            head,
        };
        let registry = Registry::new().with(format.clone()).with(TextFormat);
        let chosen = registry.detect(&probe).map(|format| format.name());
        (format.detect(&probe), chosen)
    }

    #[test]
    fn a_forced_language_wins_then_the_name_then_a_streams_first_line() {
        let head = b"#!/bin/sh\nprint(1)\n";
        let python = SyntaxFormat::new(Some("python".to_owned()), "ansi");
        for name in ["a.rs", "run"] {
            let file = temp(name, head);
            let expected = (Some(Confidence::Magic), Some("syntax"));
            assert_eq!(detected_by(&python, &file, head), expected, "{name}");
            assert_eq!(
                python.language_of(Some(&file.0), head),
                Some("Python")
            );
        }
        let unforced = SyntaxFormat::default();
        let rust = temp("main.rs", head);
        let expected = (Some(Confidence::Extension), Some("syntax"));
        assert_eq!(detected_by(&unforced, &rust, head), expected);
        assert_eq!(unforced.language_of(Some(&rust.0), head), Some("Rust"));

        // A stream has no name: its first line alone tells.
        let registry = Registry::new().with(unforced).with(TextFormat);
        let chosen = |head: &[u8]| {
            let probe = Probe { path: None, head };
            registry.detect(&probe).map(|format| format.name())
        };
        assert_eq!(chosen(b"#!/bin/sh\necho\n"), Some("syntax"));
        assert_eq!(chosen(b"fn main() {}\n"), Some("text"));
    }

    /// Every block's line, first to last.
    fn all_lines(document: &dyn Document) -> Vec<StyledLine> {
        std::iter::successors(document.first(), |&id| document.next(id))
            .map(|id| document.block(id).as_line().unwrap().clone())
            .collect()
    }

    #[test]
    fn a_stream_with_a_shebang_is_highlighted_as_a_file_with_it_is() {
        let python = b"#!/usr/bin/env python3\nx = 'a'\n";
        let stream = Input::Stream {
            store: Arc::new(few_stream::MemStore::new(python.to_vec())),
            name: "stdin".to_owned(),
            hint: None,
        };
        let opened = SyntaxFormat::default()
            .open(stream, &OpenCx::default())
            .unwrap();
        let lines = all_lines(&*opened);
        let mut spans = lines.iter().flat_map(StyledLine::spans);
        assert!(spans.any(|span| span.style.fg.is_some()), "coloured");
        let file = temp("run", python);
        let from_file = SyntaxFormat::default()
            .open(Input::File(file.0.clone()), &OpenCx::default())
            .unwrap();
        assert_eq!(lines, all_lines(&*from_file));
    }

    #[test]
    fn with_no_highlighter_lines_reached_by_a_jump_are_each_styled_alone() {
        // More prose than a checkpoint stride, so nothing that far is known,
        // then a fenced code block and prose after it.
        let mut source =
            "Some prose to read before the code, line after line.\n"
                .repeat(400);
        let tail = [
            "```rust",
            "fn main() {",
            "    let x = 1;",
            "}",
            "```",
            "After the fence, *emphasis* and a [link](#here).",
        ];
        for line in tail {
            source.push_str(line);
            source.push('\n');
        }
        let file = temp("notes.md", source.as_bytes());
        let document = SyntaxFormat::default()
            .open(Input::File(file.0.clone()), &OpenCx::default())
            .unwrap();
        let ids: Vec<BlockId> =
            std::iter::successors(document.first(), |&id| document.next(id))
                .collect();

        // A jump into the code block, then the lines after it, down past the
        // closing fence.
        let shown: Vec<StyledLine> = ids[ids.len() - 4..]
            .iter()
            .map(|&id| document.block(id).as_line().unwrap().clone())
            .collect();
        let assets = global().get_or_init(SyntaxAssets::load);
        let markdown = SyntaxStyler::new(
            assets,
            assets.language("Markdown").unwrap(),
            assets.syntax_theme("ansi").unwrap(),
        );
        let alone: Vec<StyledLine> = tail[2..]
            .iter()
            .map(|line| {
                let mut out = StyledLine::default();
                markdown.style(
                    line.as_bytes(),
                    &mut markdown.initial(),
                    &mut out,
                );
                out
            })
            .collect();
        assert_eq!(shown, alone);
        // Carrying the jump's guess on would take the closing fence for an
        // opening one, and the prose after it for code.
        let mut st = markdown.initial();
        let mut carried = StyledLine::default();
        for line in &tail[2..] {
            carried = StyledLine::default();
            markdown.style(line.as_bytes(), &mut st, &mut carried);
        }
        assert_ne!(carried, alone[3]);
    }
}
