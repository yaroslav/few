//! The PDF format among few's others: which inputs it takes, and how
//! opening one ends.

mod common;

use std::io;
use std::path::Path;
use std::sync::Arc;

use few_doc::{BlockId, BookView, Document, Refresh};
use few_fmt_csv::CsvFormat;
use few_fmt_image::ImageFormat;
use few_fmt_man::ManFormat;
use few_fmt_pdf::test_support::PdfBuilder;
use few_fmt_pdf::{PdfFormat, PdfOpens};
use few_fmt_syntax::SyntaxFormat;
use few_fmt_text::{AnsiFormat, TextFormat};
use few_format::{
    Format, Input, OpenCx, OpenError, PROBE_LEN, Probe, Registry,
};
use few_stream::{ByteStore, MemStore};

use common::fixture;

/// Every format few has, the PDF one first, as few registers them.
fn every_format() -> Registry {
    Registry::new()
        .with(PdfFormat::new(PdfOpens::Pages))
        .with(ManFormat::default())
        .with(AnsiFormat)
        .with(ImageFormat)
        .with(CsvFormat::default())
        .with(SyntaxFormat::default())
        .with(TextFormat)
}

/// The name of the format `registry` takes the file at `path` as.
fn detected(registry: &Registry, path: &Path) -> &'static str {
    let bytes = std::fs::read(path).unwrap();
    let head = &bytes[..bytes.len().min(PROBE_LEN)];
    let probe = Probe {
        path: Some(path),
        head,
    };
    registry.detect(&probe).map_or("nothing", |f| f.name())
}

#[test]
fn detection_takes_pdfs_and_leaves_the_rest() {
    let pdf = PdfBuilder::new().page(200.0, 100.0).build();
    let mut far = b"x".repeat(1100);
    far.extend_from_slice(&pdf);
    let rows: [(&str, Vec<u8>, &str); 6] = [
        ("paper.pdf", pdf.clone(), "pdf"),
        // Its bytes decide, not its name.
        ("paper.png", pdf.clone(), "pdf"),
        (
            "mail.pdf",
            PdfBuilder::new()
                .page(200.0, 100.0)
                .junk_before_header(600)
                .build(),
            "pdf",
        ),
        ("far.pdf", far, "text"),
        // Text that only mentions a PDF's header.
        (
            "notes.txt",
            b"A PDF starts with %PDF-1.7 and a binary comment.\n".to_vec(),
            "text",
        ),
        (
            "plain.pdf",
            std::fs::read(fixture("plain.pdf")).unwrap(),
            "pdf",
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    let registry = every_format();
    for (name, bytes, format) in rows {
        let path = dir.path().join(name);
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(detected(&registry, &path), format, "{name}");
    }

    // A PDF opens as its pages.
    let path = dir.path().join("paper.pdf");
    let doc = registry
        .open(Input::File(path), &OpenCx::default(), None)
        .unwrap();
    let pages = doc.book().expect("a document of pages");
    assert_eq!((pages.units(), pages.shows()), (1, BookView::Pages));
    // As does one on standard input, whose head has no name to go by.
    let store: Arc<dyn ByteStore> = Arc::new(MemStore::new(pdf));
    let input = Input::Stream {
        store,
        name: "stdin".to_owned(),
        hint: None,
    };
    let doc = registry.open(input, &OpenCx::default(), None).unwrap();
    assert_eq!(doc.total_lines(), Some(1));
    assert!(doc.block(BlockId(0)).as_image().is_some());
}

/// A store that hasn't taken in all of a stream yet.
struct StillComing(MemStore);

impl ByteStore for StillComing {
    fn len(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_at(offset, buf)
    }
    fn refresh(&self) -> io::Result<Refresh> {
        Ok(Refresh::Unchanged)
    }
    fn is_complete(&self) -> bool {
        false
    }
}

#[test]
fn opening_ends_with_the_pages_or_a_reason() {
    let format = PdfFormat::new(PdfOpens::Pages);
    let open = |input| format.open(input, &OpenCx::default());
    let reason = |opened: Result<Arc<dyn Document>, OpenError>| match opened {
        Err(OpenError::Unreadable(reason)) => reason,
        Err(other) => panic!("not a reason of the file's: {other:?}"),
        Ok(_) => panic!("opened"),
    };

    assert_eq!(
        reason(open(Input::File(fixture("locked.pdf")))),
        "this PDF needs a password"
    );
    let dir = tempfile::tempdir().unwrap();
    let damaged = dir.path().join("damaged.pdf");
    std::fs::write(&damaged, b"%PDF-1.7\nnothing a PDF holds\n").unwrap();
    assert_eq!(reason(open(Input::File(damaged))), "the file is damaged");
    let missing = dir.path().join("missing.pdf");
    match open(Input::File(missing.clone())) {
        Err(OpenError::Io { path, source }) => {
            assert_eq!(path, missing);
            assert_eq!(source.kind(), io::ErrorKind::NotFound);
        }
        other => panic!("{:?}", other.map(|_| ())),
    }

    // A stream opens once all of it is in: before, it is no PDF yet.
    let pdf = PdfBuilder::new()
        .page(200.0, 100.0)
        .page(200.0, 100.0)
        .build();
    let coming: Arc<dyn ByteStore> =
        Arc::new(StillComing(MemStore::new(pdf.clone())));
    let stream = |store| Input::Stream {
        store,
        name: "stdin".to_owned(),
        hint: None,
    };
    assert!(matches!(open(stream(coming)), Err(OpenError::NoFormat)));
    let whole: Arc<dyn ByteStore> = Arc::new(MemStore::new(pdf.clone()));
    let doc = open(stream(whole)).unwrap();
    assert_eq!(doc.total_lines(), Some(2));
    let cut: Arc<dyn ByteStore> = Arc::new(MemStore::new(pdf[..40].to_vec()));
    assert_eq!(reason(open(stream(cut))), "the file is damaged");
}
