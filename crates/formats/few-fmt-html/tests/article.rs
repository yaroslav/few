//! A page's article alone, as a reader view finds it:
//! `tests/fixtures/news.html` is a made-up saved news page, its story between
//! a header, a menu, a sidebar and a footer.

mod common;

use std::path::Path;

use common::{fixture, rows, settings, texts};
use few_fmt_html::{MAX_ARTICLE_BYTES, article_of};
use few_format::OpenError;

#[test]
fn an_article_is_found_in_a_saved_news_page() {
    let path = fixture("news.html");
    let page = std::fs::read(&path).unwrap();
    let doc = article_of(&page, Some(&path), &settings())
        .unwrap()
        .expect("an article");
    let shown = rows(&doc, 100).join("\n");
    // Its title above, then its paragraphs in order.
    assert!(
        shown.starts_with("# Harbour bridge reopens after repairs\n"),
        "{shown}"
    );
    let at = |piece: &str| {
        shown
            .find(piece)
            .unwrap_or_else(|| panic!("{piece:?} in {shown}"))
    };
    assert!(at("eight months of repairs") < at("barriers were lifted"));
    assert!(at("barriers were lifted") < at("twenty years"));
    // None of what frames it.
    let text = texts(&doc).join("\n");
    for framing in ["Most read", "Advertisement", "Copyright"] {
        assert!(!text.contains(framing), "{framing:?} in {text}");
    }
    // The same page as XHTML, a script closed in its own start tag in its
    // head (which HTML's parser would take to hold the rest of the page):
    // read as XML means it. So are elements closed so after a script's text
    // holding a `<` and a quote, and after a name of letters beyond ASCII,
    // and the text of a CDATA section.
    let xhtml = String::from_utf8(page)
        .unwrap()
        .replace(
            "<!doctype html>\n<html lang=\"en\">",
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <html xmlns=\"http://www.w3.org/1999/xhtml\" lang=\"en\">",
        )
        .replace(
            "<meta charset=\"utf-8\">",
            "<meta charset=\"utf-8\"/><script src=\"a.js\"/>",
        )
        .replace(
            "<body>",
            "<body><p>A <x\u{fc}\u{fc}/><title/>mark.</p>\
             <script>if (a <b) go(); // don't stop</script><p>It's \
             <textarea/>here.</p>",
        )
        .replace("eight months of", "eight months <![CDATA[of]]>");
    let doc = article_of(
        xhtml.as_bytes(),
        Some(&path.with_extension("xhtml")),
        &settings(),
    )
    .unwrap()
    .expect("an article in the XHTML page");
    let shown = rows(&doc, 100);
    assert_eq!(shown[0], "# Harbour bridge reopens after repairs");
    let shown = shown.join("\n");
    assert!(shown.contains("eight months of repairs"), "{shown}");
}

#[test]
fn a_page_with_no_article_or_too_large_gets_none() {
    // A page of links: nothing to read.
    let menu = "<!doctype html><title>Menu</title><nav><ul>\
                <li><a href=a.html>One</a></li><li><a \
                href=b.html>Two</a></li>\
                </ul></nav><footer><p>Contact</p></footer>";
    assert!(
        article_of(menu.as_bytes(), None, &settings())
            .unwrap()
            .is_none()
    );
    // A page past the most an article is looked for in, in bytes or in
    // elements, is refused before the finding holds any of it.
    let long = vec![b' '; MAX_ARTICLE_BYTES as usize + 1];
    let dense = "<b>".repeat(1_000_000).into_bytes();
    // And one nesting a hundred thousand deep, which the finding would walk
    // by recursion.
    let deep = format!(
        "<!doctype html><article>{}<p>{}</p></article>",
        "<div>".repeat(100_000),
        "Words in a sentence that reads as text. ".repeat(40)
    )
    .into_bytes();
    // So is an XHTML page nesting deep only as HTML's parser reads it, as the
    // finding does (XML's closes each `div` with the element around it): from
    // a file named so, and from a pipe, which says so in its first bytes.
    let xdeep = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <html \
         xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Deep</title>\
         </head>\
         <body><article><h1>Deep</h1><p>{}</p>{}</article></body></html>",
        "Words in a sentence that reads as text. ".repeat(40),
        "<x><div>x</x>".repeat(300),
    )
    .into_bytes();
    let file = Path::new("deep.xhtml");
    let too_large = "too large for the article view";
    let too_deep = "nested too deeply for the article view";
    for (page, path, reason) in [
        (long, None, too_large),
        (dense, None, too_large),
        (deep, None, too_deep),
        (xdeep.clone(), Some(file), too_deep),
        (xdeep, None, too_deep),
    ] {
        match article_of(&page, path, &settings()) {
            Err(OpenError::TooLarge(said)) => {
                assert_eq!(said, reason, "{path:?}")
            }
            other => panic!("{path:?}: {:?}", other.map(|doc| doc.is_some())),
        }
    }
}
