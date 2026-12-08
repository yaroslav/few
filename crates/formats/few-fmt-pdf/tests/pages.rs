//! A PDF's pages: drawn as a viewer shows them turned and cropped, sizes kept
//! within bounds, what the file says of itself, a parse made again that never
//! costs a drawing, and a scanned page told from others once drawn, decoding
//! whole at its scan's resolution.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use few_doc::{Decoding, ImageSource};
use few_fmt_pdf::test_support::{PdfBuilder, raw_pdf};
use few_fmt_pdf::{Facts, PageImage, PdfFile};

use common::{
    RED, WHITE, cpu_time, drawn, in_memory, jpeg2000, one_page, opened, page,
    pixel,
};

#[test]
fn turned_and_cropped_pages_draw_as_a_viewer_shows_them() {
    // Each page is 200 × 100 pt with a red rectangle in a corner, drawn 1 px
    // to the point.
    let file = opened(
        PdfBuilder::new()
            // In the lower left corner, 50 along the foot and 20 up. Turned a
            // quarter clockwise, the foot runs down the left side: the corner
            // is the upper left.
            .page(200.0, 100.0)
            .rotate(90)
            .rect(0.0, 0.0, 50.0, 20.0, [255, 0, 0])
            // Turned three quarters (a quarter the other way), the foot runs
            // up the right side: the corner is the lower right.
            .page(200.0, 100.0)
            .rotate(270)
            .rect(0.0, 0.0, 50.0, 20.0, [255, 0, 0])
            // Cropped so and turned a quarter: the crop's foot, where the
            // rectangle lies 30 along and 10 up, runs down the left side.
            .page(200.0, 100.0)
            .crop(50.0, 20.0, 150.0, 80.0)
            .rotate(90)
            .rect(50.0, 20.0, 30.0, 10.0, [255, 0, 0])
            .build(),
    );

    // The page, the size drawn, and where the rectangle shows: columns, then
    // rows.
    let rows = [
        (0, (100, 200), (0, 20), (0, 50)),
        (1, (100, 200), (80, 100), (150, 200)),
        (2, (60, 100), (0, 10), (0, 30)),
    ];
    for (page, size, (left, right), (top, bottom)) in rows {
        let image = drawn(&file, page, size);
        for y in 0..size.1 {
            for x in 0..size.0 {
                let inside =
                    (left..right).contains(&x) && (top..bottom).contains(&y);
                let on_an_edge =
                    [left, right].contains(&x) || [top, bottom].contains(&y);
                if !on_an_edge {
                    let want = if inside { RED } else { WHITE };
                    assert_eq!(
                        pixel(&image, x, y),
                        want,
                        "page {page}: ({x}, {y})"
                    );
                }
            }
        }
    }
}

#[test]
fn a_page_size_past_reason_is_kept_within_bounds() {
    // Past what a 32-bit float holds: hayro reads it as infinite.
    let endless = format!("1{}", "0".repeat(40));
    let file = opened(raw_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>"
            .to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 {endless}] >>"
        ),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 20000 10000] >>"
            .to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 10000] >>"
            .to_owned(),
    ]));

    // A page of no size a viewer can show is a point square.
    assert_eq!(file.size_pt(0), (1.0, 1.0));
    assert_eq!(page(&file, 0).size_px(), (1, 1));
    // One over 200 inches is brought down to that, keeping its shape.
    assert_eq!(file.size_pt(1), (14_400.0, 7_200.0));
    assert_eq!(page(&file, 1).size_px(), (19_200, 9_600));
    assert_eq!(file.size_pt(2), (100.0, 100.0));
    // One taller than 32 widths is shown 32 widths tall, so no page lays out
    // as more rows than that: 3,200 pt.
    assert_eq!(file.size_pt(3), (100.0, 3_200.0));
    assert_eq!(page(&file, 3).size_px(), (133, 4_267));
    // As wide as the column, they are 1, 0.5, 1 and 32 widths tall: 34.5 in
    // all.
    let ends: Vec<f64> = (0..4).map(|n| file.fraction_end(n)).collect();
    assert_eq!(ends, [1.0 / 34.5, 1.5 / 34.5, 2.5 / 34.5, 1.0]);
    for n in 0..4 {
        drawn(&file, n, (40, 20));
    }
}

#[test]
fn facts_tell_version_title_and_author() {
    let facts = |version, title: Option<&str>, author: Option<&str>| Facts {
        version,
        title: title.map(str::to_owned),
        author: author.map(str::to_owned),
    };
    let greek = [0x03, 0x95, 0x03, 0xbb, 0x03, 0xad, 0x03, 0xbd, 0x03, 0xb7];
    let utf16 = |prefix: &[u8]| [&[0xfe, 0xff], prefix, &greek[..]].concat();
    let _greek_le =
        [0x95, 0x03, 0xbb, 0x03, 0xad, 0x03, 0xbd, 0x03, 0xb7, 0x03];
    let rows = [
        (
            // PDFDocEncoding: é, en dash, the fi ligature, the euro, a bullet
            // and a breve, a bell left out, a line break as a space.
            PdfBuilder::new()
                .page(10.0, 10.0)
                .title(b"Caf\xe9\x07 \x85 \x93ne \xa0 \x80 \x18\nend")
                .author(utf16(&[]))
                .build(),
            facts("1.7", Some("Café – ﬁne € • ˘ end"), Some("Ελένη")),
        ),
        (
            // A language mark before UTF-16 text is left out; UTF-8 after its
            // mark.
            PdfBuilder::new()
                .page(10.0, 10.0)
                .title(b"\xef\xbb\xbfna\xc3\xafve")
                .author(utf16(&[0x00, 0x1b, b'e', b'l', 0x00, 0x1b]))
                .build(),
            facts("1.7", Some("naïve"), Some("Ελένη")),
        ),
        (
            // The catalog's version is the one that counts.
            raw_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R /Version /2.0 >>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>",
            ]),
            facts("2.0", None, None),
        ),
    ];
    for (n, (bytes, expected)) in rows.into_iter().enumerate() {
        assert_eq!(opened(bytes).facts(), &expected, "row {n}");
    }
}

/// A colour of its own for page `n`.
fn colour(n: u32) -> [u8; 3] {
    [(n % 256) as u8, (n * 7 % 256) as u8, (255 - n % 256) as u8]
}

/// `pages` pages, each filled with its own colour.
fn coloured_pages(pages: u32) -> Vec<u8> {
    let mut pdf = PdfBuilder::new();
    for n in 0..pages {
        let (w, h) = if n % 3 == 0 {
            (100.0, 50.0)
        } else {
            (50.0, 100.0)
        };
        pdf = pdf.page(w, h).rect(0.0, 0.0, w, h, colour(n));
    }
    pdf.build()
}

#[test]
fn a_slow_parse_again_never_costs_the_drawing_that_set_it_off() {
    // A bound of a byte: the first page drawn sets off a parse again. It is
    // made on the thread that asked for the drawing, once the drawing thread
    // has handed the drawing back, so the time a drawing is waited for never
    // counts it, however slow it is (and the time on a busy machine's clock
    // plays no part in telling so).
    let file =
        PdfFile::open_holding(in_memory(coloured_pages(2)), 1).unwrap();
    let parsed_on = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&parsed_on);
    file.when_parsed_again(move || {
        record.lock().unwrap().push(std::thread::current().id())
    });
    let first = PageImage::new(Arc::clone(&file), 0)
        .unwrap()
        .with_hook(Duration::from_secs(3600), || {});

    let image = first.render((10, 10)).expect("the drawing");
    let [r, g, b] = colour(0);
    assert_eq!(pixel(&image, 5, 5), [r, g, b, 255]);
    assert_eq!(file.parses(), 2);
    assert_eq!(*parsed_on.lock().unwrap(), [std::thread::current().id()]);

    // Drawn again, larger, from the new parse.
    let larger = first.render((20, 20)).expect("a larger drawing");
    assert_eq!(pixel(&larger, 10, 10), [r, g, b, 255]);
}

#[test]
fn a_page_of_pictures_alone_is_a_scan_drawn_whole_at_its_resolution() {
    // Pages of 72 × 96 pt: 96 × 128 px at 100%, 96 pixels to the inch.
    let page_of = |pdf: PdfBuilder| pdf.page(72.0, 96.0);
    // A picture `w` by `h` px, each pixel telling where it is.
    let picture = |(w, h): (u32, u32)| -> Vec<u8> {
        (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| [x as u8, y as u8, 128]))
            .collect()
    };
    let filling = |pdf: PdfBuilder| {
        pdf.image(0.0, 0.0, 72.0, 96.0, (192, 384), &picture((192, 384)))
    };
    let rows = [
        // Over the whole page, it is 2 of its pixels to one across and 3
        // down: drawn whole, the page is 3 times its size at 100%, every
        // picture pixel its own.
        (
            "a picture over the page",
            filling(page_of(PdfBuilder::new())),
            Some((288, 384)),
        ),
        (
            "and words no one sees over it",
            filling(page_of(PdfBuilder::new())).invisible_text(
                8.0,
                60.0,
                10.0,
                "scanned words",
            ),
            Some((288, 384)),
        ),
        (
            "and words shown over it",
            filling(page_of(PdfBuilder::new())).text(
                8.0,
                60.0,
                10.0,
                "printed words",
            ),
            None,
        ),
        // What the picture hides doesn't show.
        (
            "over a white page painted first",
            filling(page_of(PdfBuilder::new()).rect(
                0.0,
                0.0,
                72.0,
                96.0,
                [255, 255, 255],
            )),
            Some((288, 384)),
        ),
        (
            "over words shown under it",
            filling(page_of(PdfBuilder::new()).text(
                8.0,
                60.0,
                10.0,
                "recognised words",
            )),
            Some((288, 384)),
        ),
        (
            "a picture over half the page",
            page_of(PdfBuilder::new()).image(
                0.0,
                0.0,
                72.0,
                48.0,
                (192, 192),
                &picture((192, 192)),
            ),
            None,
        ),
        // A larger picture off the page plays no part.
        (
            "beside a larger picture off the page",
            filling(page_of(PdfBuilder::new())).image(
                100.0,
                0.0,
                72.0,
                96.0,
                (256, 512),
                &picture((256, 512)),
            ),
            Some((288, 384)),
        ),
        // Fewer pixels than the page shows at 100%: half of them each way.
        (
            "a picture of less than 96 pixels to the inch",
            page_of(PdfBuilder::new()).image(
                0.0,
                0.0,
                72.0,
                96.0,
                (48, 64),
                &picture((48, 64)),
            ),
            None,
        ),
        // A page of 9 × 12 pt (12 × 16 px) under 300 × 400 px is 25 of them
        // to one: drawn whole at 24 times its size, as large as it is ever
        // drawn.
        (
            "a picture of more pixels than the page is ever drawn at",
            PdfBuilder::new().page(9.0, 12.0).image(
                0.0,
                0.0,
                9.0,
                12.0,
                (300, 400),
                &picture((300, 400)),
            ),
            Some((288, 384)),
        ),
    ];
    for (what, pdf, whole) in rows {
        let file = opened(pdf.build());
        let shown = page(&file, 0);
        let at_100 = shown.size_px();
        let fit = (at_100.0 / 2, at_100.1 / 2);
        // Nothing is known of what a page paints before a drawing counts it.
        assert_eq!(shown.decoding(fit), Decoding::Drawn, "{what}");
        assert_eq!(shown.whole_px(), at_100, "{what}");
        shown.render(fit).expect("the page draws");
        let Some(whole) = whole else {
            assert_eq!(shown.decoding(fit), Decoding::Drawn, "{what}");
            assert_eq!(shown.decoding((288, 384)), Decoding::Drawn, "{what}");
            assert_eq!(shown.whole_px(), at_100, "{what}");
            continue;
        };
        assert_eq!(shown.whole_px(), whole, "{what}");
        for (target, decoding) in [
            (fit, Decoding::Smaller),
            ((whole.0, whole.1 - 1), Decoding::Smaller),
            (whole, Decoding::Whole),
            ((2 * whole.0, 2 * whole.1), Decoding::Whole),
        ] {
            assert_eq!(
                shown.decoding(target),
                decoding,
                "{what}: {target:?}"
            );
        }
        let decoded = shown.decode_whole().expect("the page decodes whole");
        assert!(decoded.opaque, "{what}");
        let image = &decoded.image;
        assert_eq!((image.width, image.height), whole, "{what}");
    }

    // A JPEG 2000 picture of 5100 × 6600 px over a page of 306 × 396 pt (408
    // × 528 px at 100%), 12.5 of its pixels to one: drawn at the fit or at
    // 150% it decodes a few levels down, within what a page may hold, but
    // whole it decodes in full, past that. Refused there, the page is no scan
    // from then on and still draws at those sizes.
    let file = opened(one_page(
        (306, 396),
        b"q 306 0 0 396 0 0 cm /I Do Q",
        "/XObject << /I 5 0 R >>",
        vec![common::picture(
            "/Width 5100 /Height 6600 /Filter /JPXDecode",
            &jpeg2000(5100, 6600),
        )],
    ));
    let shown = page(&file, 0);
    shown.render((204, 264)).expect("the fit draws");
    assert_eq!(shown.whole_px(), (5100, 6600));
    let refused = shown.decode_whole().err().map(|e| e.0);
    assert_eq!(refused.as_deref(), Some("too large to show"));
    assert_eq!(shown.decoding((612, 792)), Decoding::Drawn);
    assert_eq!(shown.whole_px(), (408, 528));
    for size in [(204, 264), (612, 792)] {
        shown
            .render(size)
            .unwrap_or_else(|e| panic!("{size:?}: {e}"));
    }

    // Pages of many pictures are no scans, told in about the time counting
    // them takes anyway: a picture of a pixel painted 30,000 times across the
    // page as a diagonal sliver, the same clipped away, and over all of the
    // page.
    let sliver = "q 612 792 -0.3 0.25 0 0 cm /I Do Q\n";
    let all_of_it = "q 612 0 0 792 0 0 cm /I Do Q\n";
    for (what, first, painted) in [
        ("a sliver", "", sliver),
        ("a sliver clipped away", "0 0 1 1 re W n\n", sliver),
        ("all of the page", "", all_of_it),
    ] {
        let content = format!("{first}{}", painted.repeat(30_000));
        let file = opened(one_page(
            (612, 792),
            content.as_bytes(),
            "/XObject << /I 5 0 R >>",
            vec![common::picture(
                "/Width 1 /Height 1 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8",
                &[128],
            )],
        ));
        let shown = page(&file, 0);
        let started = cpu_time();
        let _ = shown.counted_bytes((1160, 1501));
        let took = cpu_time() - started;
        assert!(took < Duration::from_secs(1), "{what}: {took:?}");
    }
}
