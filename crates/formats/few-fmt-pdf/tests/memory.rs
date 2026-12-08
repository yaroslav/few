//! What drawing a page holds, measured: every allocation of the process
//! counted, and the most it holds at once while a page is drawn compared with
//! what few counted before drawing it, for each kind of picture, pattern,
//! mask and path a page paints. And pages made to make hayro hold far more,
//! refused before they hold much at all.
//!
//! `quadrants.j2k` is few-fmt-image's fixture of that name (OpenJPEG's
//! `opj_compress -i quadrants.png -o quadrants.j2k`, 64 by 32 pixels), told
//! here that it is larger.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use few_doc::ImageSource;
use few_fmt_pdf::test_support::{compressed_pdf, raw_pdf, stream_object};
use few_fmt_pdf::{PageImage, PdfError, PdfFile};
use image::codecs::jpeg::JpegEncoder;

use common::{
    bomb, deflated, in_memory, jpeg2000, one_page, opened, picture, read_deep,
};

/// Counts the bytes the process holds, and the most it held.
struct Counted;

static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

fn grown(by: usize) {
    let now = HELD.fetch_add(by, Ordering::SeqCst) + by;
    MOST.fetch_max(now, Ordering::SeqCst);
}

fn shrunk(by: usize) {
    HELD.fetch_sub(by, Ordering::SeqCst);
}

// SAFETY: every call goes to the system allocator as it is; only the counts
// are kept besides.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promised for `layout`.
        let at = unsafe { System.alloc(layout) };
        if !at.is_null() {
            grown(layout.size());
        }
        at
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promised for `layout`.
        let at = unsafe { System.alloc_zeroed(layout) };
        if !at.is_null() {
            grown(layout.size());
        }
        at
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: as the caller promised for `at` and `layout`.
        unsafe { System.dealloc(at, layout) };
        shrunk(layout.size());
    }

    unsafe fn realloc(
        &self,
        at: *mut u8,
        layout: Layout,
        size: usize,
    ) -> *mut u8 {
        // SAFETY: as the caller promised for `at`, `layout` and `size`.
        let moved = unsafe { System.realloc(at, layout, size) };
        if !moved.is_null() {
            // Growing, the old block and the new one are both held for a
            // moment.
            if size > layout.size() {
                grown(size);
                shrunk(layout.size());
            } else {
                shrunk(layout.size() - size);
            }
        }
        moved
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

/// Taken by each test while it measures: the counts are the whole process's.
static MEASURING: Mutex<()> = Mutex::new(());

/// The most bytes held at once, besides what was held before, while `draw`
/// runs.
fn most_held_while(draw: impl FnOnce()) -> usize {
    let before = HELD.load(Ordering::SeqCst);
    MOST.store(before, Ordering::SeqCst);
    draw();
    MOST.load(Ordering::SeqCst) - before
}

/// The page is 1,000 by 800 points, drawn a pixel a point, nine tenths of
/// that and a quarter: at its size, resized a little and resized much.
const PAGE: (u32, u32) = (1000, 800);
const SIZES: [(u32, u32); 3] = [PAGE, (900, 720), (250, 200)];

/// What fills the page: `name` painted over all of it.
fn filling(name: &str) -> Vec<u8> {
    format!("q {} 0 0 {} 0 0 cm /{name} Do Q", PAGE.0, PAGE.1).into_bytes()
}

/// `len` bytes that differ from their neighbours, as a photograph's do.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

/// A page filled with one picture of the page's size: its dictionary entries
/// besides its size and data.
fn filled_with(entries: &str, data: &[u8]) -> Vec<u8> {
    let (w, h) = PAGE;
    one_page(
        PAGE,
        &filling("I"),
        "/XObject << /I 5 0 R >>",
        vec![picture(&format!("/Width {w} /Height {h} {entries}"), data)],
    )
}

fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let rgb = noise((width * height * 3) as usize);
    let mut out = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut out, 90)
        .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .unwrap();
    out.into_inner()
}

/// A JBIG2 page of `width` by `height`, all white: its page information
/// alone.
fn jbig2_page(width: u32, height: u32) -> Vec<u8> {
    // Segment 0: page information (type 48), referring to nothing, on page 1,
    // 19 bytes.
    let mut data = vec![0, 0, 0, 0, 48, 0, 1, 0, 0, 0, 19];
    data.extend_from_slice(&width.to_be_bytes());
    data.extend_from_slice(&height.to_be_bytes());
    data.extend_from_slice(&[0; 8]); // resolutions, unknown
    data.extend_from_slice(&[0, 0, 0]); // flags, no striping
    data
}

/// Each kind of thing a page paints, filling the page.
fn kinds() -> Vec<(&'static str, Vec<u8>)> {
    let (w, h) = PAGE;
    let pixels = (w * h) as usize;
    let mut kinds = vec![
        (
            "RGB",
            filled_with(
                "/ColorSpace /DeviceRGB /BitsPerComponent 8",
                &noise(pixels * 3),
            ),
        ),
        (
            "grey, packed",
            filled_with(
                "/ColorSpace /DeviceGray /BitsPerComponent 8 /Filter \
                 /FlateDecode",
                &deflated(&noise(pixels)),
            ),
        ),
        (
            "CMYK",
            filled_with(
                "/ColorSpace /DeviceCMYK /BitsPerComponent 8",
                &noise(pixels * 4),
            ),
        ),
        (
            "a bit a sample",
            filled_with(
                "/ColorSpace /DeviceGray /BitsPerComponent 1",
                &noise(pixels / 8),
            ),
        ),
        (
            "indexed",
            filled_with(
                &format!(
                    "/ColorSpace [/Indexed /DeviceRGB 255 <{}>] \
                     /BitsPerComponent 8",
                    noise(768)
                        .iter()
                        .map(|b| format!("{b:02X}"))
                        .collect::<String>()
                ),
                &noise(pixels),
            ),
        ),
        (
            "JPEG",
            filled_with(
                "/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter \
                 /DCTDecode",
                &jpeg(w, h),
            ),
        ),
        (
            "CCITT",
            // All white, Group 4: a bit a row, each the same as the one
            // before.
            filled_with(
                &format!(
                    "/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter \
                     /CCITTFaxDecode \
                     /DecodeParms << /K -1 /Columns {w} /Rows {h} >>"
                ),
                &vec![0xFF; h as usize / 8],
            ),
        ),
        (
            "JBIG2",
            filled_with(
                "/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter \
                 /JBIG2Decode",
                &jbig2_page(w, h),
            ),
        ),
        (
            "JPEG 2000",
            filled_with("/Filter /JPXDecode", &jpeg2000(w, h)),
        ),
    ];
    // RGB with a soft mask of its own size.
    kinds.push((
        "RGB, soft mask",
        one_page(
            PAGE,
            &filling("I"),
            "/XObject << /I 5 0 R >>",
            vec![
                picture(
                    &format!(
                        "/Width {w} /Height {h} /ColorSpace /DeviceRGB \
                         /BitsPerComponent 8 \
                         /SMask 6 0 R"
                    ),
                    &noise(pixels * 3),
                ),
                picture(
                    &format!(
                        "/Width {w} /Height {h} /ColorSpace /DeviceGray \
                         /BitsPerComponent 8"
                    ),
                    &noise(pixels),
                ),
            ],
        ),
    ));
    // An inline picture, as small as they are meant to be.
    let mut inline =
        format!("q {w} 0 0 {h} 0 0 cm BI /W 200 /H 160 /CS /RGB /BPC 8 ID ")
            .into_bytes();
    inline.extend_from_slice(&noise(200 * 160 * 3));
    inline.extend_from_slice(b" EI Q");
    kinds.push(("inline", one_page(PAGE, &inline, "", Vec::new())));
    // A tiling pattern of a small picture filling the page.
    kinds.push((
        "pattern",
        one_page(
            PAGE,
            format!("/Pattern cs /P scn 0 0 {w} {h} re f").as_bytes(),
            "/Pattern << /P 5 0 R >>",
            vec![
                stream_object(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 \
                     100 100] \
                     /XStep 100 /YStep 100 /Resources << /XObject << /I 6 0 \
                     R >> >>",
                    b"q 100 0 0 100 0 0 cm /I Do Q",
                ),
                picture(
                    "/Width 100 /Height 100 /ColorSpace /DeviceRGB \
                     /BitsPerComponent 8",
                    &noise(100 * 100 * 3),
                ),
            ],
        ),
    ));
    // A soft mask over a filled page.
    kinds.push((
        "soft mask",
        one_page(
            PAGE,
            format!("/M gs 0 0 1 rg 0 0 {w} {h} re f").as_bytes(),
            "/ExtGState << /M 5 0 R >>",
            vec![
                b"<< /Type /ExtGState /SMask << /S /Luminosity /G 6 0 R >> >>"
                .to_vec(),
                stream_object(
                    &format!(
                        "/Type /XObject /Subtype /Form /BBox [0 0 {w} {h}] \
                         /Group << /S /Transparency >>"
                    ),
                    format!("0.5 g 0 0 {w} {h} re f").as_bytes(),
                ),
            ],
        ),
    ));
    // Paths: 2,000 lines across the page, and as many squares.
    let mut paths = Vec::new();
    for i in 0..2_000 {
        let x = i % w;
        paths.extend_from_slice(
            format!("{x} 0 m {} {h} l S ", w - x).as_bytes(),
        );
        paths
            .extend_from_slice(format!("{x} {} 5 5 re f ", i % h).as_bytes());
    }
    kinds.push(("paths", one_page(PAGE, &paths, "", Vec::new())));
    // Text: 3,000 glyphs a line, in a font few never has to read.
    let mut text = b"BT /F 10 Tf ".to_vec();
    for line in 0..70 {
        text.extend_from_slice(
            format!("1 0 0 1 10 {} Tm (", 790 - line * 11).as_bytes(),
        );
        text.extend_from_slice(&[b'W'; 170]);
        text.extend_from_slice(b") Tj ");
    }
    text.extend_from_slice(b"ET");
    kinds.push((
        "text",
        one_page(
            PAGE,
            &text,
            "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             >> >>",
            Vec::new(),
        ),
    ));
    kinds
}

#[test]
fn drawing_never_holds_more_than_was_counted() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    for (kind, bytes) in kinds() {
        for size in SIZES {
            // Waited for however long a debug build takes.
            let page = PageImage::new(opened(bytes.clone()), 0)
                .unwrap()
                .with_hook(Duration::from_secs(300), || {});
            let counted = page
                .counted_bytes(size)
                .unwrap_or_else(|| panic!("{kind}: not counted"));
            let mut drawn = None;
            let held = most_held_while(|| drawn = Some(page.render(size)));
            let drawn = drawn.unwrap();
            assert!(drawn.is_ok(), "{kind} at {size:?}: {:?}", drawn.err());
            // The drawing itself is budgeted apart: four bytes a pixel, and
            // as much again for vello_cpu's buffers.
            let drawing = u64::from(size.0) * u64::from(size.1) * 8;
            eprintln!(
                "{kind} at {size:?}: held {held}, counted {counted} \
                 and {drawing} for the drawing"
            );
            assert!(
                held as u64 <= counted + drawing,
                "{kind} at {size:?}: held {held}, counted {counted} \
                 + {drawing}"
            );
        }
    }
}

/// A page that paints the picture object `object` over all of it.
fn painting(object: Vec<u8>) -> Vec<u8> {
    one_page(PAGE, &filling("I"), "/XObject << /I 5 0 R >>", vec![object])
}

/// A page whose content is `content`, packed with flate.
fn packed_content(content: &[u8]) -> Vec<u8> {
    let packed = deflated(content);
    let mut all = one_page(PAGE, b"", "", Vec::new());
    // The page's content object, packed, in place of the empty one.
    let empty = b"<<  /Length 0 >>\nstream\n\nendstream";
    let at = all.windows(empty.len()).position(|w| w == empty).unwrap();
    let mut object = format!(
        "<< /Filter /FlateDecode /Length {} >>\nstream\n",
        packed.len()
    )
    .into_bytes();
    object.extend_from_slice(&packed);
    object.extend_from_slice(b"\nendstream");
    all.splice(at..at + empty.len(), object);
    all
}

/// 80 MiB of `byte`, packed: what each stream below inflates to. Packed once
/// for each byte (packing 80 MiB takes seconds in a debug build), before
/// anything is measured.
fn eighty_mib(byte: u8) -> Vec<u8> {
    static PACKED: Mutex<BTreeMap<u8, Vec<u8>>> = Mutex::new(BTreeMap::new());
    let mut packed = PACKED.lock().unwrap_or_else(PoisonError::into_inner);
    packed
        .entry(byte)
        .or_insert_with(|| bomb(80 << 20, byte))
        .clone()
}

/// A page filling a square in the colour space `space`, named `C0`, set with
/// `set`; with `objects` from 5 on.
fn coloured(space: &str, set: &str, objects: Vec<Vec<u8>>) -> Vec<u8> {
    one_page(
        PAGE,
        format!(
            "/C0 cs {set} sc 0 0 50 50 re f BT /F0 12 Tf 10 50 Td (abc) Tj ET"
        )
        .as_bytes(),
        &format!(
            "/ColorSpace << /C0 {space} >> /Font << /F0 << /Type /Font \
             /Subtype /Type1 \
                  /BaseFont /Helvetica >> >>"
        ),
        objects,
    )
}

fn icc_bomb() -> Vec<u8> {
    coloured(
        "[/ICCBased 5 0 R]",
        "1 0 0",
        vec![stream_object("/N 3 /Filter /FlateDecode", &eighty_mib(0))],
    )
}

fn lookup_bomb() -> Vec<u8> {
    coloured(
        "[/Indexed /DeviceRGB 255 5 0 R]",
        "7",
        vec![stream_object("/Filter /FlateDecode", &eighty_mib(0))],
    )
}

fn tint_bomb() -> Vec<u8> {
    coloured(
        "[/Separation /Spot /DeviceRGB 5 0 R]",
        "1",
        vec![stream_object(
            "/FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1] /Filter \
             /FlateDecode",
            &eighty_mib(b' '),
        )],
    )
}

/// A sampled function of one input and three outputs, its samples inflating
/// to 80 MiB.
fn sampled() -> Vec<u8> {
    stream_object(
        "/FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [27962027] \
         /BitsPerSample 8 /Filter /FlateDecode",
        &eighty_mib(7),
    )
}

fn function_bomb() -> Vec<u8> {
    one_page(
        PAGE,
        b"/Sh0 sh BT /F0 12 Tf 10 50 Td (abc) Tj ET",
        "/Shading << /Sh0 << /ShadingType 2 /ColorSpace /DeviceRGB /Coords \
         [0 0 100 0] \
         /Function 5 0 R >> >> /Font << /F0 << /Type /Font /Subtype /Type1 \
         /BaseFont /Helvetica >> >>",
        vec![sampled()],
    )
}

fn transfer_bomb() -> Vec<u8> {
    one_page(
        PAGE,
        b"/G0 gs 0 0 50 50 re f BT /F0 12 Tf 10 50 Td (abc) Tj ET",
        "/ExtGState << /G0 << /TR 5 0 R >> >> /Font << /F0 << /Type /Font \
         /Subtype /Type1 \
         /BaseFont /Helvetica >> >>",
        vec![sampled()],
    )
}

/// A page showing text in the font `F1`, object 5, with `objects` from 6 on.
fn in_font(font: &str, objects: Vec<Vec<u8>>) -> Vec<u8> {
    let mut all = vec![font.as_bytes().to_vec()];
    all.extend(objects);
    one_page(
        PAGE,
        b"BT /F1 12 Tf 10 50 Td <0041> Tj (abc) Tj ET",
        "/Font << /F1 5 0 R >>",
        all,
    )
}

fn to_unicode_bomb() -> Vec<u8> {
    in_font(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 \
         R >>",
        vec![stream_object("/Filter /FlateDecode", &eighty_mib(b' '))],
    )
}

/// A page showing text in a font only a graphics state sets (no `Tf`), its
/// ToUnicode map inflating to 80 MiB.
fn state_font_bomb() -> Vec<u8> {
    one_page(
        PAGE,
        b"/GS1 gs BT 10 50 Td (abc) Tj ET",
        "/ExtGState << /GS1 << /Font [5 0 R 12] >> >>",
        vec![
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode \
              6 0 R >>".to_vec(),
            stream_object("/Filter /FlateDecode", &eighty_mib(b' ')),
        ],
    )
}

fn cid_map_bomb() -> Vec<u8> {
    in_font(
        "<< /Type /Font /Subtype /Type0 /BaseFont /Helvetica /Encoding \
         /Identity-H \
         /DescendantFonts [6 0 R] >>",
        vec![
            b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Helvetica \
               /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) \
              /Supplement 0 >> \
               /FontDescriptor << /Type /FontDescriptor /FontName /Helvetica \
              /Flags 32 \
               /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent \
              -200 \
               /CapHeight 700 /StemV 80 >> /CIDToGIDMap 7 0 R >>"
                .to_vec(),
            stream_object("/Filter /FlateDecode", &eighty_mib(0)),
        ],
    )
}

/// A page drawing form `X`, whose content inflates to 80 MiB, and text.
fn form_bomb() -> Vec<u8> {
    one_page(
        PAGE,
        b"/X Do BT /F0 12 Tf 10 50 Td (abc) Tj ET",
        "/XObject << /X 5 0 R >> /Font << /F0 << /Type /Font /Subtype /Type1 \
         /BaseFont /Helvetica >> >>",
        vec![stream_object(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Filter \
             /FlateDecode",
            &eighty_mib(b' '),
        )],
    )
}

/// A page setting a soft mask whose group's content inflates to 80 MiB, then
/// text.
fn mask_bomb() -> Vec<u8> {
    one_page(
        PAGE,
        b"/G0 gs BT /F0 12 Tf 10 50 Td (abc) Tj ET",
        "/ExtGState << /G0 << /SMask << /S /Luminosity /G 5 0 R >> >> >> \
         /Font << /F0 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> \
         >>",
        vec![stream_object(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 100] \
             /Group << /S /Transparency /CS /DeviceGray >> /Filter \
             /FlateDecode",
            &eighty_mib(b' '),
        )],
    )
}

fn font_program_bomb() -> Vec<u8> {
    in_font(
        "<< /Type /Font /Subtype /TrueType /BaseFont /Embedded /FirstChar 32 \
         /LastChar 126 \
         /FontDescriptor 6 0 R >>",
        vec![
            b"<< /Type /FontDescriptor /FontName /Embedded /Flags 32 \
               /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent \
              -200 \
               /CapHeight 700 /StemV 80 /FontFile2 7 0 R >>"
                .to_vec(),
            stream_object("/Filter /FlateDecode", &eighty_mib(0)),
        ],
    )
}

/// Pages made to make hayro hold far more than a page may: each is what a
/// page paints, written so that a few bytes of the file claim gigabytes.
fn hostile() -> Vec<(&'static str, Vec<u8>)> {
    let (w, h) = PAGE;
    let grey_bit = "/ColorSpace /DeviceGray /BitsPerComponent 1";
    // A soft mask of its own for each of 2,000 squares: each drawn the page's
    // size.
    let states: String = (0..2000).map(|i| format!("/S{i} 6 0 R ")).collect();
    let mut masked = Vec::new();
    for i in 0..2000 {
        masked
            .extend_from_slice(format!("/S{i} gs 0 0 1 1 re f ").as_bytes());
    }
    let masks: Vec<Vec<u8>> = (0..2000)
        .map(|i| {
            format!(
                "<< /Type /ExtGState /SMask << /S /Luminosity /G 5 0 R /BC \
                 [{}] >> >>",
                i % 7
            )
            .into_bytes()
        })
        .collect();
    let mut mask_objects = vec![stream_object(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 {w} {h}] /Group << /S \
             /Transparency >>"
        ),
        b"0.5 g 0 0 1 1 re f",
    )];
    let mut masked_states = String::new();
    for (i, mask) in masks.into_iter().enumerate() {
        masked_states.push_str(&format!("/S{i} {} 0 R ", 6 + i));
        mask_objects.push(mask);
    }
    let _ = states;
    // A Type 3 glyph painting a 2,000 pixel square picture, shown a thousand
    // times a thousand points tall.
    let mut glyph =
        b"1000 0 d0 q 1000 0 0 1000 0 0 cm BI /W 2000 /H 2000 /CS /G /BPC 8 \
          ID "
        .to_vec();
    glyph.extend_from_slice(&[0; 16]);
    glyph.extend_from_slice(b" EI Q");
    let mut shown = b"BT /T 1000 Tf (".to_vec();
    shown.extend_from_slice(&[b'a'; 1000]);
    shown.extend_from_slice(b") Tj ET");
    let mut inline = format!(
        "q {w} 0 0 {h} 0 0 cm BI /W 20000 /H 20000 /CS /G /BPC 1 ID "
    )
    .into_bytes();
    inline.extend_from_slice(&[0; 16]);
    inline.extend_from_slice(b" EI Q");
    vec![
        (
            "a picture sized by /W and /H, a bit a sample",
            painting(stream_object(
                &format!(
                    "/Type /XObject /Subtype /Image /W 20000 /H \
                     20000 {grey_bit}"
                ),
                &[0; 16],
            )),
        ),
        (
            "a picture whose /W and /H outdo its /Width and /Height",
            painting(stream_object(
                &format!(
                    "/Type /XObject /Subtype /Image /Width 1 /Height 1 /W \
                     20000 /H 20000 \
                     {grey_bit}"
                ),
                &[0; 16],
            )),
        ),
        (
            "a CCITT picture whose one byte claims 100,000²",
            painting(picture(
                &format!(
                    "/Width 1 /Height 1 {grey_bit} /Filter /CCITTFaxDecode \
                     /DecodeParms << /K -1 /Columns 100000 /Rows 100000 >>"
                ),
                &[0],
            )),
        ),
        (
            "an inline picture of 20,000², a bit a sample",
            one_page(PAGE, &inline, "", Vec::new()),
        ),
        (
            "a pattern whose tile is 65,535 pixels square",
            one_page(
                PAGE,
                format!("/Pattern cs /P scn 0 0 {w} {h} re f").as_bytes(),
                "/Pattern << /P 5 0 R >>",
                vec![stream_object(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 \
                     1] \
                     /XStep 10000 /YStep 10000 /Matrix [3000 0 0 3000 0 0]",
                    b"0 0 1 rg 0 0 1 1 re f",
                )],
            ),
        ),
        (
            "2,000 soft masks, each the drawing's size",
            one_page(
                PAGE,
                &masked,
                &format!("/ExtGState << {masked_states}>>"),
                mask_objects,
            ),
        ),
        (
            "a content stream inflating to 80 MiB",
            packed_content(&vec![b' '; 80 << 20]),
        ),
        (
            "a predictor's row of 16 GB",
            painting(picture(
                "/Width 10 /Height 10 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8 \
                 /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns \
                 1000000000 \
                 /Colors 8 /BitsPerComponent 16 >>",
                &deflated(&[0; 64]),
            )),
        ),
        ("an ICC profile inflating to 80 MiB", icc_bomb()),
        ("a ToUnicode map inflating to 80 MiB", to_unicode_bomb()),
        (
            "the ToUnicode map of a font a graphics state sets, inflating to \
             80 MiB",
            state_font_bomb(),
        ),
        ("an indexed colour table inflating to 80 MiB", lookup_bomb()),
        ("a shading's function inflating to 80 MiB", function_bomb()),
        (
            "a separation's tint function inflating to 80 MiB",
            tint_bomb(),
        ),
        ("a transfer function inflating to 80 MiB", transfer_bomb()),
        ("a CID to glyph map inflating to 80 MiB", cid_map_bomb()),
        (
            "a Type 3 glyph painting a large picture, shown 1,000 times",
            one_page(
                PAGE,
                &shown,
                "/Font << /T << /Type /Font /Subtype /Type3 /FontBBox [0 0 \
                 1000 1000] \
                 /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 5 0 R >> \
                 /Encoding << /Differences [97 /a] >> /FirstChar 97 \
                 /LastChar 97 \
                 /Widths [1000] >> >>",
                vec![stream_object("", &glyph)],
            ),
        ),
    ]
}

/// What the refusal of a hostile page may hold: what it takes to read the
/// page's own bytes, and the count's bookkeeping.
const LITTLE: usize = 32 << 20;

#[test]
fn what_would_make_hayro_hold_far_more_is_refused_holding_little() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    for (case, bytes) in hostile() {
        let page = PageImage::new(opened(bytes), 0)
            .unwrap()
            .with_hook(Duration::from_secs(300), || {});
        assert!(
            page.can_draw_at(PAGE),
            "{case}: refused before a drawing counted it"
        );
        let mut drawn = None;
        let held = most_held_while(|| drawn = Some(page.render(PAGE)));
        // A picture decoded again for each of a thousand glyphs would take
        // hayro minutes before it held too much.
        let why = if case.starts_with("a Type 3 glyph") {
            "the page would take too long to draw"
        } else {
            "too large to show"
        };
        assert_eq!(
            drawn.unwrap().err().map(|e| e.0).as_deref(),
            Some(why),
            "{case}"
        );
        eprintln!("{case}: refused, holding {held}");
        assert!(held < LITTLE, "{case}: held {held}");
        assert!(!page.can_draw_at(PAGE), "{case}: the count is forgotten");
    }
}

/// What reading a hostile page's text may hold: what it takes to read the
/// page's own bytes, and the walk's bookkeeping.
const READING_LITTLE: usize = 32 << 20;

#[test]
fn text_that_would_make_hayro_hold_far_more_says_why_holding_little() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    for (case, bytes) in [
        (
            "a content stream inflating to 80 MiB",
            packed_content(&vec![b' '; 80 << 20]),
        ),
        ("a form inflating to 80 MiB", form_bomb()),
        ("a soft mask's group inflating to 80 MiB", mask_bomb()),
        ("an ICC profile inflating to 80 MiB", icc_bomb()),
        ("an indexed colour table inflating to 80 MiB", lookup_bomb()),
        (
            "a separation's tint function inflating to 80 MiB",
            tint_bomb(),
        ),
        ("a shading's function inflating to 80 MiB", function_bomb()),
        ("a transfer function inflating to 80 MiB", transfer_bomb()),
        ("a ToUnicode map inflating to 80 MiB", to_unicode_bomb()),
        (
            "the ToUnicode map of a font a graphics state sets, inflating to \
             80 MiB",
            state_font_bomb(),
        ),
        ("a CID to glyph map inflating to 80 MiB", cid_map_bomb()),
        ("a font program inflating to 80 MiB", font_program_bomb()),
    ] {
        let file = opened(bytes);
        let mut read = None;
        let held = most_held_while(|| read = Some(read_deep(&file, 0)));
        let read = read.unwrap();
        eprintln!("{case}: {:?}, holding {held}", read.failed());
        assert_eq!(
            read.failed(),
            Some("its text is too large to read"),
            "{case}"
        );
        assert!(held < READING_LITTLE, "{case}: held {held}");
    }
}

/// A PDF of `pages` pages, each showing `glyphs` glyphs in one place, each
/// glyph (code 1 of a Helvetica told by its ToUnicode map) saying `letters`
/// letters, A to Z and on again.
fn long_glyphs(letters: usize, glyphs: usize, pages: usize) -> Vec<u8> {
    let said: String = (0..letters)
        .map(|i| format!("{:04X}", 0x41 + i % 26))
        .collect();
    let map = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
         1 begincodespacerange <00> <FF> endcodespacerange\n\
         1 beginbfchar <01> <{said}> endbfchar\n\
         endcmap CMapName currentdict /CMap defineresource pop end end"
    );
    let content =
        format!("BT /F1 1 Tf 10 50 Td ({}) Tj ET", "\\001".repeat(glyphs));
    // 1: the catalog, 2: the page tree, 3: the content every page shares, 4:
    // the map, 5: the font, then the pages.
    let kids: String =
        (0..pages).map(|n| format!("{} 0 R ", 6 + n)).collect();
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>")
            .into_bytes(),
        stream_object("/Filter /FlateDecode", &deflated(content.as_bytes())),
        stream_object("", map.as_bytes()),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 4 0 \
          R >>".to_vec(),
    ];
    for _ in 0..pages {
        objects.push(
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] \
               /Resources << /Font << /F1 5 0 R >> >> /Contents 3 0 R >>"
                .to_vec(),
        );
    }
    raw_pdf(&objects)
}

/// The letters a page's paragraphs say.
fn letters(page: &few_fmt_pdf::PageText) -> String {
    page.blocks().iter().map(|p| p.text()).collect()
}

#[test]
fn a_glyph_that_says_a_whole_paragraph_keeps_only_its_start() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    // 20,000 glyphs of 2,000 letters each: 40 million letters, told by 16
    // kilobytes.
    let file = opened(long_glyphs(2_000, 20_000, 1));
    let before = HELD.load(Ordering::SeqCst);
    let page = read_deep(&file, 0);
    let kept = HELD.load(Ordering::SeqCst) - before;

    // A glyph says 64 letters at most, and a page a million (2^20): 16,384
    // glyphs.
    let text = letters(&page);
    assert_eq!(text.len(), 1 << 20);
    assert_eq!(
        &text[..70],
        "ABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLABCD\
         EF"
    );
    assert!(kept < 40 << 20, "kept {kept}");
}

#[test]
fn the_text_kept_stays_within_its_bytes() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    // Twelve pages of a million letters each, kept as read: far more than 64
    // MiB.
    let file = opened(long_glyphs(64, 16_384, 12));
    let before = HELD.load(Ordering::SeqCst);
    for n in 0..12 {
        assert_eq!(read_deep(&file, n).blocks()[0].text().len(), 1 << 20);
    }
    let kept = HELD.load(Ordering::SeqCst) - before;

    assert!(kept < 64 << 20, "kept {kept}");
    assert!(
        file.text().cached(0).is_none(),
        "the first page read is still kept"
    );
    assert!(
        file.text().cached(11).is_some(),
        "the last page read is gone"
    );
}

/// A PDF whose page tree lists `pages` pages, each an empty dictionary
/// written in place: five bytes of the file a page.
fn listing(pages: usize) -> Vec<u8> {
    let mut tree = b"<< /Type /Pages /Kids [".to_vec();
    for _ in 0..pages {
        tree.extend_from_slice(b"<<>> ");
    }
    tree.extend_from_slice(format!("] /Count {pages} >>").as_bytes());
    raw_pdf(&[b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), tree])
}

#[test]
fn a_pdf_listing_more_pages_than_few_keeps_is_refused_holding_little() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    // 600,000 pages, which hayro would keep 2.2 KB of each; 3 MB of file,
    // written plainly or packed in object streams.
    for (case, bytes) in [
        ("listed in place", listing(600_000)),
        ("each an object of its own, packed", {
            let mut objects: Vec<Vec<u8>> =
                vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
            let kids: String =
                (0..600_000).map(|n| format!("{} 0 R ", 3 + n)).collect();
            objects.push(
                format!("<< /Type /Pages /Kids [{kids}] /Count 600000 >>")
                    .into_bytes(),
            );
            objects
                .extend((0..600_000).map(|_| b"<< /Type /Page >>".to_vec()));
            compressed_pdf(&objects)
        }),
    ] {
        let mut opened = None;
        let held = most_held_while(|| {
            opened = Some(PdfFile::open(in_memory(bytes)))
        });
        assert_eq!(
            opened.unwrap().err(),
            Some(PdfError::TooManyPages),
            "{case}"
        );
        // What it takes to read the tree (packed, decoding its object stream,
        // as hayro would too): a fifteenth of the 1.3 GB hayro would have
        // kept.
        eprintln!("{case}: refused, holding {held}");
        assert!(held < 96 << 20, "{case}: held {held}");
    }
}
