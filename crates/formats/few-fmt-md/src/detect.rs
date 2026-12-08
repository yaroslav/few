//! Markdown told by its name: nothing in its content tells it apart from
//! text.

use std::path::Path;

/// The extensions of markdown files, lower case.
const EXTENSIONS: [&str; 5] = ["md", "markdown", "mdown", "mkd", "mdx"];

/// Whether `path` names a markdown file: `.md`, `.markdown`, `.mdown`, `.mkd`
/// or `.mdx`, in any case.
#[must_use]
pub fn is_markdown_name(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}
