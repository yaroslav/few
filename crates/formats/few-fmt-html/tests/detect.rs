//! Which inputs are HTML pages, and which parser reads each.

use std::path::Path;

use few_fmt_html::{HtmlFormat, Parser};
use few_format::{Confidence, Format, Probe};

const XHTML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
    <!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \
    \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n\
    <html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"en\">\n\
    <head><title/></head><body><p>Hi</p></body></html>\n";

/// `text` in UTF-16, little-endian, after its byte order mark.
fn utf16le(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    out
}

/// How sure few is that an input is a page, and the parser that reads it.
type Detected = Option<(Confidence, Parser)>;

/// What few makes of an input named `name` that starts with `head`: how
/// sure it is the input is a page, and the parser that reads it.
fn detected(name: Option<&str>, head: &[u8]) -> Detected {
    let probe = Probe {
        path: name.map(Path::new),
        head,
    };
    Some((
        HtmlFormat::default().detect(&probe)?,
        HtmlFormat::parser(&probe),
    ))
}

#[test]
fn a_page_is_told_by_its_name_or_by_how_it_starts() {
    use Confidence::{Extension, FirstLine};
    use Parser::{Html, Xhtml};
    let bom_comments = [
        b"\xEF\xBB\xBF \n\t<!-- generated -->\n<!--x-->".as_slice(),
        b"<!DOCTYPE html>\n<html><p>Hi",
    ]
    .concat();
    let utf16 = utf16le("<!-- a -->\r\n<!doctype html><title>x</title>");
    let rows: Vec<(Option<&str>, &[u8], Detected)> = vec![
        // By how it starts, after a byte order mark, white space and
        // comments.
        (None, b"<!DOCTYPE html>\n<html>", Some((FirstLine, Html))),
        (None, &bom_comments, Some((FirstLine, Html))),
        (None, &utf16, Some((FirstLine, Html))),
        // An XML declaration with an XHTML root goes to the XML parser.
        (None, XHTML.as_bytes(), Some((FirstLine, Xhtml))),
        // By its name, whatever it holds, in any case.
        (Some("page.html"), b"hello", Some((Extension, Html))),
        (Some("dir/PAGE.HTM"), b"", Some((Extension, Html))),
        (
            Some("book/ch1.Xhtml"),
            b"<p>x</p>",
            Some((Extension, Xhtml)),
        ),
        // Not pages.
        (
            None,
            b"<?xml version=\"1.0\"?>\n<note><to>x</to></note>",
            None,
        ),
        (
            None,
            b"<?xml version=\"1.0\"?>\n<svg \
              xmlns=\"http://www.w3.org/2000/svg\"/>",
            None,
        ),
        (
            None,
            b"Notes\n\nThe <html> element is the root of a page.\n",
            None,
        ),
        (None, b"<!-- never closed <html>", None),
        // An XML declaration with an `html` root of no XHTML namespace isn't
        // one by content.
        (None, b"<?xml version=\"1.0\"?><html><p>x</p></html>", None),
        (Some("notes.txt"), b"plain text", None),
    ];
    for (name, head, want) in rows {
        assert_eq!(
            detected(name, head),
            want,
            "{name:?} {:?}",
            String::from_utf8_lossy(head)
        );
    }
}
