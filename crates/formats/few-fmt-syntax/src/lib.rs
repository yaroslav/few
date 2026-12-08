//! Syntax highlighting: the bundled syntaxes and syntax themes, finding the
//! language of a file, syntax-theme colours as terminal styles, and a styler
//! that highlights line by line.

#![warn(missing_docs)]

mod assets;
mod colour;
mod format;
mod styler;

pub use assets::{Language, SyntaxAssets, SyntaxTheme, global};
pub use colour::style_of;
pub use format::SyntaxFormat;
pub use styler::{MAX_HIGHLIGHT_LINE, SyntaxState, SyntaxStyler};
