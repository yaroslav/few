//! Marks in a picture: `m` keeps the zoom asked and the top and left of
//! what shows, as shares of the picture, and `'` brings that zoom and that
//! view back (landing once the zoom is drawn, or at once where it shows at
//! once); the letter sits beside the row holding the marked top at the zoom
//! in use. Moving before the zoom is drawn keeps the middle, as `+` does.

use few_doc::ImageZoom;
use few_graphics::Protocol;
use proptest::prelude::*;

use super::zoom::showing;
use super::*;
use crate::test_image::TestImage;

/// Draws frames and runs the drawing each asks for, as a worker would,
/// until none is asked for.
fn settle(a: &mut App) {
    loop {
        frame(a);
        let Some(job) = a.take_decode() else {
            return;
        };
        feed(a, [job.run()]);
    }
}

/// The picture's row on top, and the columns it is panned by.
fn view(a: &App) -> (u32, u32) {
    (a.file().viewport.top().offset, a.file().hscroll)
}

/// The zoom asked, and the zoom the picture is laid out at.
fn zooms(a: &App) -> (ImageZoom, ImageZoom) {
    let image = &a.file().image;
    (image.zoom(), image.layout_zoom())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Whatever the picture, the terminal, the zoom and the view it is
    /// marked at, and the zooms after: `'a` brings back the zoom asked, the
    /// row on top and the pan there were once the mark was set, each
    /// drawing landed.
    #[test]
    fn a_picture_mark_round_trips_through_any_zooms(
        size in (20u32..600, 20u32..600),
        iterm2: bool,
        start in -2i8..5,
        down in 0u32..40,
        right in 0u32..60,
        keys in prop::collection::vec(
            prop_oneof![Just("+"), Just("-"), Just("0")],
            0..5,
        ),
    ) {
        let protocol = if iterm2 {
            Protocol::Iterm2
        } else {
            Protocol::Kitty
        };
        let mut a = showing(
            Preset::Default,
            Some(protocol),
            TestImage::new(size),
            (40, 12),
        );
        settle(&mut a);
        let key = if start < 0 { "-" } else { "+" };
        for _ in 0..start.unsigned_abs() {
            press(&mut a, key);
            settle(&mut a);
        }
        if down > 0 {
            press(&mut a, &format!("{down}j"));
        }
        if right > 0 {
            press(&mut a, &format!("{right}l"));
        }
        press(&mut a, "ma");
        settle(&mut a);
        let marked = (zooms(&a), view(&a));
        for key in keys {
            press(&mut a, key);
            settle(&mut a);
        }
        press(&mut a, "'a");
        settle(&mut a);
        prop_assert_eq!((zooms(&a), view(&a)), marked);
    }
}
