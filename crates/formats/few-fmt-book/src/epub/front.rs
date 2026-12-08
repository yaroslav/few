//! A book's front: the page few writes before its first part, its cover,
//! its title and its authors (the page every format's front shares), and a
//! page of a picture standing as a part.

use super::xml::{encoded, escaped};

/// A page of the picture at `path` (its path in the archive) alone, its line
/// saying `name` where it can't be shown: a part that is a picture.
pub(crate) fn picture_page(path: &str, name: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <html \
         xmlns=\"http://www.w3.org/1999/xhtml\"><head><title></title></head>\
         <body>\n\
         <div><img src=\"{}\" alt=\"{}\"/></div>\n</body></html>\n",
        escaped(&encoded(path)),
        escaped(name)
    )
}
