//! Which bytes are a PDF, and how opening one ends: with its pages, or with a
//! reason it can't be read; never with a panic.
//!
//! Fixtures (`tests/fixtures/`):
//! - `plain.pdf`: `PdfBuilder::new().page(200.0, 100.0).rect(20.0, 20.0,
//!   60.0, 30.0, [255, 0, 0]).text(100.0, 40.0, 12.0, "least
//!   test").title("least test") .author("Anonymous").write("plain.pdf")`.
//! - `locked.pdf`, opened only with a password:
//!   `qpdf --encrypt user owner 256 -- plain.pdf locked.pdf` (qpdf 12.4.2).
//! - `owner-only.pdf`, encrypted (AES-128) with an empty password for
//!   reading: `qpdf --encrypt '' owner 128 --use-aes=y -- plain.pdf
//!   owner-only.pdf` (qpdf 12.4.2).

mod common;

use few_doc::ImageSource;
use few_fmt_pdf::test_support::{PdfBuilder, compressed_pdf, raw_pdf};
use few_fmt_pdf::{PageImage, PdfError, PdfFile};
use proptest::prelude::*;

use common::{RED, drawn, fixture, in_memory, mapped, pixel};

#[test]
fn an_owner_only_pdf_opens() {
    let plain = PdfFile::open(mapped(&fixture("plain.pdf"))).unwrap();
    let owner_only =
        PdfFile::open(mapped(&fixture("owner-only.pdf"))).unwrap();

    assert_eq!(owner_only.count(), 1);
    assert_eq!(owner_only.facts().title.as_deref(), Some("least test"));
    assert_eq!(owner_only.facts().author.as_deref(), Some("Anonymous"));
    let decrypted = drawn(&owner_only, 0, (400, 200));
    assert_eq!(pixel(&decrypted, 60, 120), RED, "the rectangle");
    assert!(
        decrypted == drawn(&plain, 0, (400, 200)),
        "the page differs from the unencrypted one"
    );
}

/// The objects of a PDF of `pages` pages a point square, each its own object,
/// listed in order by the page tree, and the first listed once more when
/// `again`.
fn pages_listed(pages: usize, again: bool) -> Vec<Vec<u8>> {
    let mut kids: String =
        (0..pages).map(|n| format!("{} 0 R ", 3 + n)).collect();
    if again {
        kids.push_str("3 0 R");
    }
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>")
            .into_bytes(),
    ];
    objects.extend(
        (0..pages).map(|_| b"<< /Type /Page /MediaBox [0 0 1 1] >>".to_vec()),
    );
    objects
}

/// A file with something of everything a page draws: text, a rectangle, a
/// picture, two pages of other sizes, a title.
fn something_of_everything() -> Vec<u8> {
    let picture: Vec<u8> =
        (0..16 * 8 * 3).map(|i| (i * 37 % 256) as u8).collect();
    PdfBuilder::new()
        .page(200.0, 100.0)
        .text(10.0, 70.0, 14.0, "Hello, pages")
        .rect(10.0, 10.0, 50.0, 20.0, [0, 128, 255])
        .image(100.0, 10.0, 80.0, 40.0, (16, 8), &picture)
        .page(100.0, 150.0)
        .rotate(270)
        .invisible_text(10.0, 10.0, 9.0, "hidden words")
        .title("something")
        .build()
}

/// How a damaged file came to be.
#[derive(Clone, Debug)]
enum Damage {
    /// Cut short after this many bytes.
    Cut(usize),
    /// These bytes changed: at each place, XORed with the value.
    Flipped(Vec<(usize, u8)>),
}

fn damage(len: usize) -> impl Strategy<Value = Damage> {
    prop_oneof![
        (0..len).prop_map(Damage::Cut),
        prop::collection::vec((0..len, 1..=255u8), 1..12)
            .prop_map(Damage::Flipped),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 96,
        ..ProptestConfig::default()
    })]

    #[test]
    fn garbage_is_damaged_never_a_panic(
        damage in damage(something_of_everything().len()),
    ) {
        let mut bytes = something_of_everything();
        match damage {
            Damage::Cut(len) => bytes.truncate(len),
            Damage::Flipped(flips) => {
                for (at, with) in flips {
                    bytes[at] ^= with;
                }
            }
        }
        // Opening and drawing end, whichever way, without a panic reaching
        // the caller.
        if let Ok(file) = PdfFile::open(in_memory(bytes)) {
            for n in 0..file.count().min(2) {
                let page =
                    PageImage::new(std::sync::Arc::clone(&file), n).unwrap();
                let (w, h) = page.size_px();
                prop_assert!(w >= 1 && h >= 1);
                let _ = page.can_draw_at((48, 24));
                if let Ok(image) = page.render((48, 24)) {
                    prop_assert_eq!((image.width, image.height), (48, 24));
                }
            }
        }
    }
}

/// A PDF whose cross-reference table holds `subsections` empty subsections
/// before the real one, and whose page tree lists `absent` references to
/// objects that do not exist, besides one real page: a file crafted to make a
/// scan of the xref and the tree costly.
fn xref_bomb(subsections: usize, absent: usize) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    let mut kids = String::from("3 0 R ");
    for i in 0..absent {
        let _ = std::fmt::Write::write_fmt(
            &mut kids,
            format_args!("{} 0 R ", 1_000_000 + i),
        );
    }
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{kids}] /Count 1 >>").into_bytes(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>".to_vec(),
    ];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(b"xref\n");
    for _ in 0..subsections {
        out.extend_from_slice(b"0 0\n");
    }
    let size = objects.len() + 1;
    out.extend_from_slice(
        format!("0 {size}\n0000000000 65535 f \n").as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n\
             %%EOF\n"
        )
        .as_bytes(),
    );
    out
}

#[test]
fn a_pdf_whose_xref_and_page_tree_are_a_bomb_opens_or_is_refused_in_time() {
    // A plain file with the same tree opens with its one page, so a valid
    // xref and tree with many empty subsections and many absent references
    // does not break the count.
    let small = PdfFile::open(in_memory(xref_bomb(1000, 1000)))
        .expect("a small bomb opens");
    assert_eq!(small.count(), 1);

    // The large bomb (about 9 MiB) opens or is refused within two seconds,
    // never spinning.
    let bytes = xref_bomb(1_000_000, 400_000);
    assert!(bytes.len() > 8 << 20);
    let start = std::time::Instant::now();
    let outcome = PdfFile::open(in_memory(bytes));
    let took = start.elapsed();
    assert!(
        took < std::time::Duration::from_secs(2),
        "opening took {took:?}"
    );
    match outcome {
        Ok(file) => assert_eq!(file.count(), 1),
        Err(PdfError::Damaged | PdfError::TooManyPages) => {}
        Err(e) => panic!("unexpected error: {e}"),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    /// However many pages a well-formed file lists, and whether it is listed
    /// plainly or packed into object streams, few counts exactly that many:
    /// the fast lookup counts the same pages the file has.
    #[test]
    fn a_well_formed_files_pages_are_counted_exactly(
        pages in 1usize..60,
        packed in any::<bool>(),
    ) {
        let objects = pages_listed(pages, false);
        let bytes = if packed {
            compressed_pdf(&objects)
        } else {
            raw_pdf(&objects)
        };
        let file = PdfFile::open(in_memory(bytes))
            .expect("a well-formed file opens");
        prop_assert_eq!(file.count() as usize, pages);
    }
}
