//! The display's scale: how many of its pixels make a point, as browsers
//! count image sizes. Asked of CoreGraphics on macOS; not known elsewhere.
//! Only for showing images: never on the way to the first text frame.

/// The main display's pixels per point, rounded to 1, 2 or 3 (2 on a
/// Retina display). `None` when there is no display to ask, as in a
/// session without a screen, and on other systems.
#[must_use]
pub fn display_scale() -> Option<u8> {
    #[cfg(target_os = "macos")]
    {
        macos::main_display_size()
            .and_then(|(pixels, points)| scale_of(pixels, points))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// `pixels` over `points`, rounded and kept to 1..=3.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn scale_of(pixels: usize, points: usize) -> Option<u8> {
    let scale = pixels.checked_add(points / 2)?.checked_div(points)?;
    Some(scale.clamp(1, 3) as u8)
}

#[cfg(target_os = "macos")]
mod macos {
    use libloading::os::unix::{Library, RTLD_LAZY, RTLD_LOCAL};
    use std::ffi::c_void;
    use std::mem::ManuallyDrop;

    /// Loaded when asked, not linked: linking it slows every start by a
    /// few milliseconds, text or not.
    const CORE_GRAPHICS: &str =
        "/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics";

    type DisplayMode = *mut c_void;

    /// The main display's current mode: its width in pixels and in points.
    /// The first call connects to the window server (tens of
    /// milliseconds).
    pub(super) fn main_display_size() -> Option<(usize, usize)> {
        // SAFETY: a valid path and flags; loading a system framework runs
        // its initialisers, which it is built to allow at any time.
        let lib = unsafe {
            Library::open(Some(CORE_GRAPHICS), RTLD_LAZY | RTLD_LOCAL)
        }
        .ok()?;
        // The handle stays open (system frameworks are never unloaded), so
        // the functions found in it stay valid for the rest of the process.
        let lib = ManuallyDrop::new(lib);
        // SAFETY: each symbol is CoreGraphics' function of that name, with
        // the signature its headers declare: `CGDirectDisplayID` is a
        // `uint32_t`, `CGDisplayModeRef` a pointer, `size_t` a `usize`.
        unsafe {
            let main_display = *lib
                .get::<unsafe extern "C" fn() -> u32>(b"CGMainDisplayID\0")
                .ok()?;
            let copy_mode = *lib
                .get::<unsafe extern "C" fn(u32) -> DisplayMode>(
                    b"CGDisplayCopyDisplayMode\0",
                )
                .ok()?;
            let pixel_width = *lib
                .get::<unsafe extern "C" fn(DisplayMode) -> usize>(
                    b"CGDisplayModeGetPixelWidth\0",
                )
                .ok()?;
            let width = *lib
                .get::<unsafe extern "C" fn(DisplayMode) -> usize>(
                    b"CGDisplayModeGetWidth\0",
                )
                .ok()?;
            let release = *lib
                .get::<unsafe extern "C" fn(DisplayMode)>(
                    b"CGDisplayModeRelease\0",
                )
                .ok()?;
            // The mode is ours (a copy), or null for a display not there;
            // released once, after its last use.
            let mode = copy_mode(main_display());
            if mode.is_null() {
                return None;
            }
            let size = (pixel_width(mode), width(mode));
            release(mode);
            Some(size)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_display_scale_is_its_pixels_per_point_one_two_or_three() {
        // (pixels, points, scale)
        let table = [
            (2880, 1440, Some(2)),
            // A scaled mode, 1.5 pixels a point, rounds up.
            (2160, 1440, Some(2)),
            // Never past 3, never below 1.
            (8640, 1440, Some(3)),
            (100, 1440, Some(1)),
            // No points: no scale.
            (2880, 0, None),
        ];
        for (pixels, points, want) in table {
            assert_eq!(scale_of(pixels, points), want, "{pixels}/{points}");
        }

        // Asks the real display: whatever it says is a scale few can use.
        assert!(display_scale().is_none_or(|s| (1..=3).contains(&s)));
    }
}
