//! What a page's fonts give its text: bold, italic, fixed-width. Each font
//! met while a page's text is measured is looked at once (its name, its
//! descriptor's flags, weight and italic angle), and each glyph run hayro
//! draws is told its font by the key hayro gives it: an outline glyph's
//! font's key, or, for a Type 3 glyph, one of the 257 keys hayro can give the
//! glyphs of a Type 3 font.

use std::collections::HashMap;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};

use hayro::hayro_interpret::font::OutlineFontData;
use hayro::hayro_syntax::object::dict::keys::{
    BASE_FONT, DESCENDANT_FONTS, FLAGS, FONT_DESC, FONT_NAME, FONT_WEIGHT,
    ITALIC_ANGLE, NAME,
};
use hayro::hayro_syntax::object::{Array, Dict, Name};
use lru::LruCache;
use siphasher::sip128::{Hasher128, SipHasher13};

/// How many fonts' looks a file keeps, however many pages use them.
const FONTS_KEPT: usize = 1024;

/// How many Type 3 fonts' glyph keys a file keeps (4 KiB each).
const TYPE3_KEPT: usize = 64;

/// A font descriptor's FixedPitch flag.
const FIXED_PITCH: u32 = 1;

/// A font descriptor's Italic flag.
const ITALIC_FLAG: u32 = 1 << 6;

/// A font descriptor's ForceBold flag.
const FORCE_BOLD: u32 = 1 << 18;

/// The least weight that is bold.
const BOLD_WEIGHT: f64 = 600.0;

/// The least slant, in degrees either way, that is italic.
const ITALIC_ANGLE_MIN: f64 = 5.0;

/// What a font gives the text set in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct FontLook(u8);

impl FontLook {
    /// Neither bold, nor italic, nor fixed-width.
    pub(crate) const PLAIN: FontLook = FontLook(0);
    /// Fixed-width: code.
    pub(crate) const CODE: FontLook = FontLook(FontLook::FIXED);
    const BOLD: u8 = 1;
    const ITALIC: u8 = 2;
    const FIXED: u8 = 4;

    pub(crate) fn bold(self) -> bool {
        self.0 & FontLook::BOLD != 0
    }

    pub(crate) fn italic(self) -> bool {
        self.0 & FontLook::ITALIC != 0
    }

    pub(crate) fn fixed(self) -> bool {
        self.0 & FontLook::FIXED != 0
    }

    /// Both looks: what either says.
    pub(crate) fn with(self, other: FontLook) -> FontLook {
        FontLook(self.0 | other.0)
    }

    /// What both say: the look of what stands between text set in each (the
    /// space between two words).
    pub(crate) fn shared(self, other: FontLook) -> FontLook {
        FontLook(self.0 & other.0)
    }

    fn set(self, flag: u8, on: bool) -> FontLook {
        if on { FontLook(self.0 | flag) } else { self }
    }

    /// From the font dictionary `font`: its name (`BaseFont`, else its
    /// descriptor's `FontName`, else a Type 3 font's `Name`) and its
    /// descriptor (a Type 0 font's descendant's): the FixedPitch, Italic and
    /// ForceBold flags, a weight of 600 or more, a slant of 5° or more either
    /// way.
    pub(crate) fn of_font(font: &Dict<'_>) -> FontLook {
        let descendant = font
            .get::<Array<'_>>(DESCENDANT_FONTS)
            .and_then(|fonts| fonts.iter::<Dict<'_>>().next());
        let descriptor = font.get::<Dict<'_>>(FONT_DESC).or_else(|| {
            descendant.and_then(|font| font.get::<Dict<'_>>(FONT_DESC))
        });
        let name = font
            .get::<Name<'_>>(BASE_FONT)
            .or_else(|| {
                descriptor.as_ref().and_then(|descriptor| {
                    descriptor.get::<Name<'_>>(FONT_NAME)
                })
            })
            .or_else(|| font.get::<Name<'_>>(NAME));
        let look = name.map_or(FontLook::PLAIN, |name| {
            FontLook::of_name(&String::from_utf8_lossy(&name))
        });
        let Some(descriptor) = descriptor else {
            return look;
        };
        // Flags are a 32-bit field, which a writer may give as a negative
        // number.
        let flags = descriptor
            .get::<f64>(FLAGS)
            .filter(|flags| flags.is_finite())
            .map_or(0, |flags| flags as i64 as u32);
        let weight = descriptor.get::<f64>(FONT_WEIGHT).unwrap_or(0.0);
        let angle = descriptor.get::<f64>(ITALIC_ANGLE).unwrap_or(0.0);
        look.set(FontLook::FIXED, flags & FIXED_PITCH != 0)
            .set(
                FontLook::ITALIC,
                flags & ITALIC_FLAG != 0 || angle.abs() >= ITALIC_ANGLE_MIN,
            )
            .set(
                FontLook::BOLD,
                flags & FORCE_BOLD != 0 || weight >= BOLD_WEIGHT,
            )
    }

    /// From a font's name alone, its subset prefix (`ABCDEF+`) dropped: TeX's
    /// own names (`CMBX10`, `CMTI10`, `CMTT10`, …) by the letters in them,
    /// any other by its words.
    pub(crate) fn of_name(name: &str) -> FontLook {
        let name = match name.split_once('+') {
            Some((prefix, rest))
                if prefix.len() == 6
                    && prefix.bytes().all(|b| b.is_ascii_uppercase()) =>
            {
                rest
            }
            _ => name,
        };
        tex_name(name).unwrap_or_else(|| by_words(name))
    }

    /// From what hayro read of an embedded TrueType or Type 0 font: its
    /// PostScript name, weight, slant and spacing.
    pub(crate) fn of_data(data: &OutlineFontData) -> FontLook {
        let named = data
            .postscript_name
            .as_deref()
            .map_or(FontLook::PLAIN, FontLook::of_name);
        named
            .set(
                FontLook::BOLD,
                data.weight
                    .is_some_and(|weight| f64::from(weight) >= BOLD_WEIGHT),
            )
            .set(FontLook::ITALIC, data.is_italic)
            .set(FontLook::FIXED, data.is_monospace)
    }
}

/// The look a TeX font's name gives, when it is one: `CM`, `EC`, `TC`, `SF`
/// or `LM`, then letters, then digits (`CMBX12`, `SFTT1000`), the letters
/// between telling: `TT` typewriter; `BX`, a leading `B`, or a `B` after `MI`
/// or `SS` bold; `TI`, `IT`, `SL`, `MI`, `SI` or a last `I` italic.
fn tex_name(name: &str) -> Option<FontLook> {
    let upper = name.to_ascii_uppercase();
    let rest = ["CM", "EC", "TC", "SF", "LM"]
        .iter()
        .find_map(|prefix| upper.strip_prefix(prefix))?;
    let letters_end = rest
        .find(|c: char| !c.is_ascii_uppercase())
        .unwrap_or(rest.len());
    let (letters, digits) = rest.split_at(letters_end);
    if letters.is_empty()
        || digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let has = |part: &str| letters.contains(part);
    Some(
        FontLook::PLAIN
            .set(FontLook::FIXED, has("TT"))
            .set(
                FontLook::BOLD,
                has("BX")
                    || letters.starts_with('B')
                    || has("MIB")
                    || has("SSB"),
            )
            .set(
                FontLook::ITALIC,
                ["TI", "IT", "SL", "MI", "SI"].iter().any(|part| has(part))
                    || letters.ends_with('I'),
            ),
    )
}

/// Words of a name that say it is bold.
const BOLD_WORDS: [&str; 8] = [
    "bold",
    "black",
    "heavy",
    "semibold",
    "demibold",
    "demi",
    "extrabold",
    "ultrabold",
];

/// Words of a name that say it is italic (and `it` as its last word).
const ITALIC_WORDS: [&str; 6] = [
    "italic", "oblique", "slanted", "slant", "kursiv", "inclined",
];

/// Words of a name that say it is fixed-width.
const FIXED_WORDS: [&str; 9] = [
    "mono",
    "monospace",
    "courier",
    "typewriter",
    "consolas",
    "menlo",
    "inconsolata",
    "fixed",
    "code",
];

/// The look a font's name gives by its words.
fn by_words(name: &str) -> FontLook {
    let words = words(name);
    let any = |list: &[&str]| {
        words.iter().any(|word| list.contains(&word.as_str()))
    };
    FontLook::PLAIN
        .set(FontLook::BOLD, any(&BOLD_WORDS))
        .set(
            FontLook::ITALIC,
            any(&ITALIC_WORDS)
                || words.last().is_some_and(|word| word == "it"),
        )
        .set(FontLook::FIXED, any(&FIXED_WORDS))
}

/// The words of a name, lower-cased: split at anything but a letter, where a
/// lower-case letter is followed by a capital (`BoldItalic`), and before the
/// last capital of a run of them followed by a lower-case letter (`LMMono` is
/// `LM` and `Mono`).
fn words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (at, &c) in chars.iter().enumerate() {
        if !c.is_alphabetic() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        let before = at.checked_sub(1).map(|before| chars[before]);
        let after = chars.get(at + 1).copied();
        let starts = c.is_uppercase()
            && before.is_some_and(|before| {
                before.is_alphabetic()
                    && (before.is_lowercase()
                        || after.is_some_and(char::is_lowercase))
            });
        if starts && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        word.extend(c.to_lowercase());
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// A font the reading walk met: its dictionary's key (hayro's `cache_key` of
/// it), its look, and whether it is a Type 3 font, whose glyphs are keyed
/// through [`type3_glyph_keys`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MetFont {
    pub(crate) key: u128,
    pub(crate) look: FontLook,
    pub(crate) type3: bool,
}

/// Every key hayro-interpret 0.8.0 can give a glyph of the Type 3 font keyed
/// `font`: SipHash-1-3 of the font's key and the glyph's number, which its
/// glyph simulator gives glyph names from 0 (`.notdef`) up as they are met
/// (codes are one byte, so 256 names at most). Sorted.
pub(crate) fn type3_glyph_keys(font: u128) -> [u128; 257] {
    let mut keys = std::array::from_fn(|n| {
        let mut hasher = SipHasher13::new();
        // A glyph number is hashed as the `u32` it holds.
        (font, n as u32).hash(&mut hasher);
        hasher.finish128().as_u128()
    });
    keys.sort_unstable();
    keys
}

/// The looks of a page's fonts, by the keys hayro gives its glyphs.
#[derive(Debug, Default)]
pub(crate) struct FontTable {
    /// By the key of an outline glyph's font.
    outline: HashMap<u128, FontLook>,
    /// Each Type 3 font's glyph keys, sorted, and its look.
    type3: Vec<(Arc<[u128; 257]>, FontLook)>,
}

impl FontTable {
    /// The table of the fonts `met`, Type 3 fonts' glyph keys from `memo`
    /// (worked out and kept there the first time).
    pub(crate) fn of(met: &[MetFont], memo: &Mutex<FontMemo>) -> FontTable {
        let mut table = FontTable::default();
        for font in met {
            if font.type3 {
                let mut memo =
                    memo.lock().unwrap_or_else(PoisonError::into_inner);
                let keys = memo.type3.get_or_insert(font.key, || {
                    Arc::new(type3_glyph_keys(font.key))
                });
                table.type3.push((Arc::clone(keys), font.look));
            } else {
                table.outline.insert(font.key, font.look);
            }
        }
        table
    }

    /// The look of the outline font keyed `key`: plain for one not met.
    pub(crate) fn outline(&self, key: u128) -> FontLook {
        self.outline.get(&key).copied().unwrap_or_default()
    }

    /// The look of the Type 3 font a glyph keyed `glyph` is of: plain for
    /// none met.
    pub(crate) fn type3(&self, glyph: u128) -> FontLook {
        self.type3
            .iter()
            .find(|(keys, _)| keys.binary_search(&glyph).is_ok())
            .map_or(FontLook::PLAIN, |&(_, look)| look)
    }
}

/// Looks and Type 3 glyph keys worked out once per file: a font's look once,
/// however many pages use it.
pub(crate) struct FontMemo {
    looks: LruCache<u128, FontLook>,
    type3: LruCache<u128, Arc<[u128; 257]>>,
}

impl FontMemo {
    pub(crate) fn new() -> FontMemo {
        FontMemo {
            looks: LruCache::new(
                NonZeroUsize::new(FONTS_KEPT).expect("fonts are kept"),
            ),
            type3: LruCache::new(
                NonZeroUsize::new(TYPE3_KEPT).expect("tables are kept"),
            ),
        }
    }

    /// The look of the font keyed `key`, from `font` the first time.
    pub(crate) fn look(&mut self, key: u128, font: &Dict<'_>) -> FontLook {
        *self.looks.get_or_insert(key, || FontLook::of_font(font))
    }
}
