//! Plain text format: less-style display of control characters and invalid
//! UTF-8; text in the colours and links another program gave it with escape
//! sequences; and text in another encoding than UTF-8, decoded a line at a
//! time for the styler that shows it.

#![warn(missing_docs)]

pub mod ansi;
mod ansi_styler;
pub mod decoded;
mod plain;

use std::sync::Arc;

use few_doc::Document;
use few_format::{Confidence, Format, Input, OpenCx, OpenError, Probe};

pub use ansi::has_escapes;
pub use ansi_styler::{AnsiState, AnsiStyler};
pub use decoded::{Decoded, open_text, open_text_with_headings};
pub use plain::{
    MARKER_STYLE, PlainStyler, invalid_marker, walk, walk_bytes,
};

/// Shows any file as plain text; the format of last resort.
#[derive(Clone, Copy, Debug, Default)]
pub struct TextFormat;

impl Format for TextFormat {
    fn name(&self) -> &'static str {
        "text"
    }

    fn detect(&self, _: &Probe) -> Option<Confidence> {
        Some(Confidence::Fallback)
    }

    fn open(
        &self,
        input: Input,
        cx: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        Ok(open_text(input.into_store()?, PlainStyler, cx.encoding))
    }
}

/// Text another program coloured for a terminal (`git log -p`, `ls --color`),
/// shown in its colours by an [`AnsiStyler`]. It claims input whose head has
/// an SGR or OSC sequence ([`has_escapes`]); text without one stays with
/// [`TextFormat`], which carries no state.
#[derive(Clone, Copy, Debug, Default)]
pub struct AnsiFormat;

impl Format for AnsiFormat {
    fn name(&self) -> &'static str {
        "ansi"
    }

    fn detect(&self, probe: &Probe) -> Option<Confidence> {
        has_escapes(probe.head).then_some(Confidence::Magic)
    }

    fn open(
        &self,
        input: Input,
        cx: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        Ok(open_text(input.into_store()?, AnsiStyler, cx.encoding))
    }
}
