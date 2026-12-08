//! XPM pictures (XPM 3 and XPM2): found by their first line, drawn with hex
//! colours, X11 colour names and transparency, refused with a reason when
//! they can't be shown, and never a panic whatever happens to the bytes.
//! Built here from the format, as text.

mod common;

use common::raster::*;
use common::*;
use few_format::Confidence;
use proptest::prelude::*;

const XPM: &str = "/* XPM */\n\
static char * q_xpm[] = {\n\
\"4 2 4 1\",\n\
\"r c #FF0000\",\n\
\"g c #00ff00\",\n\
\"b c blue\",\n\
\"y c Yellow\",\n\
\"rrgg\",\n\
\"bbyy\"};\n";

#[test]
fn xpm_is_found_by_its_first_line_and_shows_its_colours_in_every_notation() {
    assert_eq!(detect("noname", XPM.as_bytes()), Some(Confidence::Magic));
    let spaced = format!("\n  \t{XPM}");
    assert_eq!(detect("a.xpm", spaced.as_bytes()), Some(Confidence::Magic));
    let two = "! XPM2\n2 1 2 1\na c red\nb c blue\nab\n";
    assert_eq!(detect("a.xpm", two.as_bytes()), Some(Confidence::Magic));
    for text in ["/* XPMX */\n", "static char * q[] = {\n", "! XPM3\n"] {
        assert_eq!(detect("a.xpm", text.as_bytes()), None, "{text:?}");
    }

    {
        let img = shown("a.xpm", XPM.as_bytes());
        assert_eq!((img.width, img.height), (4, 2));
        assert_corners(&img, QUADRANTS, 0, "xpm");
    }

    {
        let xpm2 = "! XPM2\n! made by hand\n4 2 4 1\nr c #FF0000\n\
                    g c #00FF00\nb c #0000FF\ny c #FFFF00\nrrgg\nbbyy\n";
        let img = shown("a.xpm", xpm2.as_bytes());
        assert_corners(&img, QUADRANTS, 0, "xpm2");
    }

    {
        let table = |colours: &str| {
            format!(
                "/* XPM */\nstatic char *x[] = {{\n\"1 1 1 1\",\n\
                 \"a {colours}\",\n\"a\"}};\n"
            )
        };
        let cases: [(&str, [u8; 4]); 12] = [
            ("c #f80", [255, 136, 0, 255]),
            ("c #FFF888000", [255, 136, 0, 255]),
            ("c #FFFF88880000", [255, 136, 0, 255]),
            ("c none", CLEAR),
            // Case and spaces don't matter in a name.
            ("c Dark Slate Gray", [47, 79, 79, 255]),
            // X11's grey, green and maroon are not CSS's.
            ("c gray", [190, 190, 190, 255]),
            ("c green", [0, 255, 0, 255]),
            // The names X.Org's list added: CSS's, and the web and x11
            // variants of the ones that differ.
            ("c crimson", [220, 20, 60, 255]),
            ("c web gray", [128, 128, 128, 255]),
            ("c x11 maroon", [176, 48, 96, 255]),
            // Other keys are used when there is no colour; colour wins over
            // them.
            ("m black s skin g4 #111111 c #222222", [34, 34, 34, 255]),
            ("m black g4 #101010", [16, 16, 16, 255]),
        ];
        for (colours, want) in cases {
            let img = shown("a.xpm", table(colours).as_bytes());
            assert_eq!(pixel(&img, 0, 0), want, "{colours}");
        }
        for (name, want) in [
            ("LightGoldenrod", [238, 221, 130]),
            ("snow4", [139, 137, 137]),
        ] {
            let img = shown("a.xpm", table(&format!("c {name}")).as_bytes());
            let [r, g, b, a] = pixel(&img, 0, 0);
            assert_eq!(([r, g, b], a), (want, 255), "{name}");
        }
    }

    {
        let xpm = "/* XPM */\nstatic char *x[] = {\n\"3 1 2 1\",\n\
                   \". c None\",\n\"# c #000000\",\n\".#.\"};\n";
        let img = shown("a.xpm", xpm.as_bytes());
        assert_eq!(
            [pixel(&img, 0, 0), pixel(&img, 1, 0), pixel(&img, 2, 0)],
            [CLEAR, OPAQUE_BLACK, CLEAR]
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Whatever happens to a file, opening and drawing it ends with a picture
    /// or a reason: never a panic, and never a size beyond the limits.
    #[test]
    fn damaged_xpm_files_never_panic(
        flips in proptest::collection::vec(
            (any::<proptest::sample::Index>(), any::<u8>()),
            1..8,
        ),
        keep in proptest::option::of(any::<proptest::sample::Index>()),
    ) {
        let mut bytes = XPM.as_bytes().to_vec();
        for (at, value) in flips {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        if let Some(keep) = keep {
            bytes.truncate(keep.index(bytes.len()) + 1);
        }
        ends_well("d.xpm", &bytes);
    }
}

#[test]
fn xpm_is_read_past_comments_with_keys_of_any_length_and_escapes() {
    let xpm = "/* XPM */\n/* a {brace} here */\n// and { another\n\
               static char *x[] = {\n\"1 1 1 1\",\n\"a c #FF0000\",\n\
               \"a\"};\n";
    assert_eq!(pixel(&shown("a.xpm", xpm.as_bytes()), 0, 0), OPAQUE_RED);

    {
        // A space is a colour key; so are a backslash and a quote, written
        // with escapes; comments and a declaration's tail are skipped.
        let spaced = "/* XPM */\n/* columns rows */\nstatic char * x[] = {\n\
                      /* c */\n\"2 1 2 1\",\n\"  c #FF0000\",\n\
                      \"\\\\ c #0000FF\",\n\" \\\\\"\n};\n";
        let img = shown("a.xpm", spaced.as_bytes());
        assert_eq!(
            [pixel(&img, 0, 0), pixel(&img, 1, 0)],
            [OPAQUE_RED, OPAQUE_BLUE]
        );
        let quote = "/* XPM */\nstatic char *x[] = {\n\"1 1 1 1\",\n\
                     \"\\\" c #00FF00\",\n\"\\\"\"};\n";
        assert_eq!(
            pixel(&shown("a.xpm", quote.as_bytes()), 0, 0),
            OPAQUE_GREEN
        );
        for cpp in [2usize, 4] {
            let key = |n: usize| format!("{:0>width$}", n, width = cpp);
            let xpm = format!(
                "/* XPM */\nstatic char *x[] = {{\n\"2 1 2 {cpp}\",\n\
                 \"{} c #FF0000\",\n\"{} c #0000FF\",\n\"{}{}\"}};\n",
                key(7),
                key(8),
                key(8),
                key(7)
            );
            let img = shown("a.xpm", xpm.as_bytes());
            assert_eq!(
                [pixel(&img, 0, 0), pixel(&img, 1, 0)],
                [OPAQUE_BLUE, OPAQUE_RED],
                "{cpp}"
            );
        }
    }
}
