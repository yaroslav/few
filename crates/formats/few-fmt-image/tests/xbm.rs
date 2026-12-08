//! XBM pictures: found only by a `.xbm` name and their size definitions,
//! drawn black on a transparent background, refused with a reason when they
//! can't be shown, and never a panic whatever happens to the bytes. Built
//! here from the format, as text.

mod common;

use common::raster::*;
use common::*;

use few_format::Confidence;
use proptest::prelude::*;

const XBM: &str = "#define q_width 8\n\
#define q_height 4\n\
#define q_x_hot 1\n\
#define q_y_hot 2\n\
static unsigned char q_bits[] = {\n\
   0x0f, 0x0f, 0xf0, 0xf0 };\n";

#[test]
fn xbm_is_only_found_by_its_name_and_shows_set_bits_black() {
    assert_eq!(detect("a.xbm", XBM.as_bytes()), Some(Confidence::Extension));
    assert_eq!(detect("a.XBM", XBM.as_bytes()), Some(Confidence::Extension));
    // C source is source, whatever it defines.
    for name in ["a.h", "a.c", "a.txt", "noname"] {
        assert_eq!(detect(name, XBM.as_bytes()), None, "{name}");
    }
    let height_first = "#define q_height 4\n#define q_width 8\n\
                        static char q_bits[] = {0};\n";
    assert_eq!(
        detect("a.xbm", height_first.as_bytes()),
        Some(Confidence::Extension)
    );
    let commented = format!("/* made by bitmap */\n{XBM}");
    assert_eq!(
        detect("a.xbm", commented.as_bytes()),
        Some(Confidence::Extension)
    );
    for text in [
        "int main(void) { return 0; }\n",
        "#define q_width 8\nstatic char q_bits[] = {0};\n",
        "#define VERSION 3\n#define NAME \"x\"\n",
        "#define q_width wide\n#define q_height 4\n",
        "",
    ] {
        assert_eq!(detect("a.xbm", text.as_bytes()), None, "{text:?}");
    }

    {
        let img = shown("a.xbm", XBM.as_bytes());
        assert_eq!((img.width, img.height), (8, 4));
        // Least significant bit first: 0x0f sets the left four pixels.
        let row = |y| -> Vec<[u8; 4]> {
            (0..8).map(|x| pixel(&img, x, y)).collect()
        };
        assert_eq!(row(0), [[OPAQUE_BLACK; 4], [CLEAR; 4]].concat());
        assert_eq!(row(1), row(0));
        assert_eq!(row(2), [[CLEAR; 4], [OPAQUE_BLACK; 4]].concat());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Whatever happens to a file, opening and drawing it ends with a picture
    /// or a reason: never a panic, and never a size beyond the limits.
    #[test]
    fn damaged_xbm_files_never_panic(
        flips in proptest::collection::vec(
            (any::<proptest::sample::Index>(), any::<u8>()),
            1..8,
        ),
        keep in proptest::option::of(any::<proptest::sample::Index>()),
    ) {
        let mut bytes = XBM.as_bytes().to_vec();
        for (at, value) in flips {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        if let Some(keep) = keep {
            bytes.truncate(keep.index(bytes.len()) + 1);
        }
        ends_well("d.xbm", &bytes);
    }
}
