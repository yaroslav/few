//! What a page may take to draw: its size, what it paints, the time. A page
//! past them is refused with a reason before hayro draws it; within them, it
//! draws. What a page holds while it is drawn is measured in `memory.rs`.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use few_doc::{ImageError, ImageSource};
use few_fmt_image::deadline::DEADLINE;
use few_fmt_pdf::PageImage;
use few_fmt_pdf::test_support::{PdfBuilder, stream_object};

use common::{RED, one_page, opened, picture, pixel};

const TOO_LARGE: &str = "too large to show";
const TOO_SLOW: &str = "the page would take too long to draw";

/// Why a drawing failed, if it did.
fn reason(drawn: Result<few_doc::RgbaImage, ImageError>) -> Option<String> {
    drawn.err().map(|e| e.0)
}

/// Page 0 of `bytes`, with a count of the drawings that started.
fn counted(bytes: Vec<u8>) -> (PageImage, Arc<AtomicU32>) {
    let started = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&started);
    let file = opened(bytes);
    let page =
        PageImage::new(file, 0)
            .unwrap()
            .with_hook(DEADLINE, move || {
                count.fetch_add(1, Ordering::Relaxed);
            });
    (page, started)
}

#[test]
fn a_page_past_the_limits_is_refused_before_drawing() {
    let (page, started) =
        counted(PdfBuilder::new().page(200.0, 100.0).build());

    // Sides of at most 16,384 px; the drawing and what drawing it takes, 8
    // bytes a pixel, within 512 MiB.
    for (size, draws) in [
        ((16_384, 1), true),
        ((1, 16_385), false),
        ((8192, 8192), true),
        ((8193, 8192), false),
    ] {
        assert_eq!(page.can_draw_at(size), draws, "{size:?}");
        assert_eq!(page.draws_smoothly(size), draws, "{size:?}");
        if !draws {
            assert_eq!(reason(page.render(size)).as_deref(), Some(TOO_LARGE));
        }
    }
    assert_eq!(started.load(Ordering::Relaxed), 0, "a drawing started");

    let drawn = page.render((16_384, 1)).unwrap();
    assert_eq!((drawn.width, drawn.height), (16_384, 1));
}

/// A page painting the pictures named `names` times each (`I0`, `I1`, …),
/// each a pixel, with a red square first.
fn naming(names: usize, times: usize) -> Vec<u8> {
    let entries: String =
        (0..names).map(|i| format!("/I{i} 5 0 R ")).collect();
    let mut content = b"1 0 0 rg 0 0 20 20 re f ".to_vec();
    for _ in 0..times {
        for i in 0..names {
            content.extend_from_slice(
                format!("q 1 0 0 1 50 50 cm /I{i} Do Q ").as_bytes(),
            );
        }
    }
    one_page(
        (100, 100),
        &content,
        &format!("/XObject << {entries}>>"),
        vec![picture(
            "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
            &[0],
        )],
    )
}

/// A page whose red square is drawn inside forms nested `depth` deep.
fn nested(depth: usize) -> Vec<u8> {
    let mut objects = Vec::new();
    for level in 0..depth {
        let (entries, content) = if level + 1 == depth {
            (String::new(), b"1 0 0 rg 0 0 20 20 re f".to_vec())
        } else {
            (format!("/F {} 0 R", 6 + level), b"/F Do".to_vec())
        };
        objects.push(stream_object(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                 /Resources << /XObject << {entries} >> >>"
            ),
            &content,
        ));
    }
    one_page((100, 100), b"/F Do", "/XObject << /F 5 0 R >>", objects)
}

#[test]
fn names_and_nesting_past_their_bounds_are_refused() {
    // Each name looked up counts once, however often it is painted; forms are
    // followed eight deep.
    for (case, bytes, draws) in [
        ("4,096 names", naming(4096, 1), true),
        ("4,097 names", naming(4097, 1), false),
        ("one name painted 10,000 times", naming(1, 10_000), true),
        ("forms eight deep", nested(8), true),
        ("forms nine deep", nested(9), false),
    ] {
        let (page, _) = counted(bytes);
        match page.render((100, 100)) {
            Ok(image) if draws => {
                assert_eq!(pixel(&image, 2, 97), RED, "{case}")
            }
            Err(e) if !draws => assert_eq!(e.0, TOO_LARGE, "{case}"),
            other => panic!("{case}: {other:?}"),
        }
    }
}

#[test]
fn a_page_that_would_take_too_long_to_draw_is_refused_at_once() {
    // Forms seven deep, each drawing the next twenty times, the last 300
    // operators that paint nothing: 20 billion operators, which hayro would
    // take days over.
    let (page, started) = counted(busy(7, 20));
    let asked = Instant::now();
    assert_eq!(reason(page.render((200, 100))).as_deref(), Some(TOO_SLOW));
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "{:?}",
        asked.elapsed()
    );
    // At any size, without drawing it again.
    for size in [(400, 200), (20, 10)] {
        assert!(!page.can_draw_at(size), "{size:?}");
        assert_eq!(reason(page.render(size)).as_deref(), Some(TOO_SLOW));
    }
    assert_eq!(started.load(Ordering::Relaxed), 1);

    // Three deep, ten times each: 30,000 operators, drawn.
    let (page, _) = counted(busy(3, 10));
    page.render((200, 100)).unwrap();
}

/// A page drawing form `X`, the first of `levels` forms nested in one
/// another, each drawing the next `fan` times; the last builds 100 paths of a
/// line each and paints none.
fn busy(levels: usize, fan: usize) -> Vec<u8> {
    let mut objects = Vec::new();
    for level in 0..levels {
        let content = if level + 1 == levels {
            "0 0 m 1 1 l n ".repeat(100)
        } else {
            "/X Do ".repeat(fan)
        };
        objects.push(stream_object(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
                 /Resources << /XObject << /X {} 0 R >> >>",
                6 + level
            ),
            content.as_bytes(),
        ));
    }
    one_page((200, 100), b"/X Do", "/XObject << /X 5 0 R >>", objects)
}

#[test]
fn many_links_and_a_type_3_font_shown_at_many_sizes_draw() {
    // 5,000 links, each with an appearance of its own.
    let annots: String =
        (0..5000).map(|n| format!("{} 0 R ", 6 + n)).collect();
    let mut objects = vec![stream_object(
        "/Type /XObject /Subtype /Form /BBox [0 0 1 1]",
        b"0 0 1 rg 0 0 1 1 re f",
    )];
    objects.extend((0..5000).map(|n| {
        let x = n % 100;
        format!(
            "<< /Type /Annot /Subtype /Link /Rect [{x} 50 {} 51] /Border [0 \
             0 0] \
             /AP << /N 5 0 R >> >>",
            x + 1
        )
        .into_bytes()
    }));
    // The page's annotations, written into its dictionary after its
    // resources.
    let links = one_page(
        (100, 100),
        b"1 0 0 rg 0 0 20 20 re f",
        &format!(">> /Annots [{annots}] /Unused <<"),
        objects,
    );

    // A Type 3 glyph shown at 5,000 sizes.
    let mut shown = b"1 0 0 rg 0 0 20 20 re f ".to_vec();
    for n in 0..5000 {
        shown.extend_from_slice(
            format!(
                "BT /T {} Tf 50 50 Td (a) Tj ET ",
                1.0 + f64::from(n) / 1000.0
            )
            .as_bytes(),
        );
    }
    let sizes = one_page(
        (100, 100),
        &shown,
        "/Font << /T << /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 \
         1000] \
         /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 5 0 R >> \
         /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 \
         /Widths [1000] >> >>",
        vec![stream_object(
            "",
            b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f",
        )],
    );

    for (case, bytes) in [("links", links), ("Type 3 sizes", sizes)] {
        let (page, _) = counted(bytes);
        let image = page
            .render((100, 100))
            .unwrap_or_else(|e| panic!("{case}: {e:?}"));
        assert_eq!(pixel(&image, 2, 97), RED, "{case}");
    }
}
