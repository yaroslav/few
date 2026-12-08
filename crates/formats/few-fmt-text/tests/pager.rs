//! Text opened as the viewer opens it, through the registry: every byte
//! shown, those that are no text the way less shows them.

use std::sync::Arc;

use few_doc::Document;
use few_fmt_text::TextFormat;
use few_format::{Input, OpenCx, Registry};
use few_stream::MemStore;
use ratatui_core::style::Style;

/// Each line of `doc` as shown, its runs of reversed pieces in brackets.
fn shown(doc: &dyn Document) -> Vec<String> {
    std::iter::successors(doc.first(), |&id| doc.next(id))
        .map(|id| {
            let block = doc.block(id);
            let line = block.as_line().unwrap();
            let mut out = String::new();
            let mut open = false;
            for span in line.spans() {
                let text = &line.text()
                    [span.range.start as usize..span.range.end as usize];
                let reversed = span.style == Style::new().reversed();
                assert!(reversed || span.style == Style::new(), "{text:?}");
                if reversed != open {
                    out.push(if reversed { '[' } else { ']' });
                    open = reversed;
                }
                out.push_str(text);
            }
            if open {
                out.push(']');
            }
            out
        })
        .collect()
}

#[test]
fn a_text_file_opens_through_the_registry_and_shows_its_bytes_less_style() {
    let bytes = b"plain\r\ntab\there\nctl\x01\x7f\nbad\xff\nc1 \xc2\x85\n";
    let input = Input::Stream {
        store: Arc::new(MemStore::new(bytes.to_vec())),
        name: "stdin".to_owned(),
        hint: None,
    };
    let doc = Registry::new()
        .with(TextFormat)
        .open(input, &OpenCx::default(), None)
        .unwrap();
    assert_eq!(
        shown(&*doc),
        [
            "plain",
            "tab\there",
            "ctl[^A^?]",
            "bad[<FF>]",
            "c1 [<U+0085>]"
        ]
    );
}
