//! What an HEVC sequence parameter set says that few needs before a
//! picture is decoded: the size the decoder makes room for, and the colours
//! its video usability information describes (H.265 7.3.2.2 and E.2.1).

/// What a sequence parameter set says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sps {
    /// The coded size: what the decoder makes room for, before the
    /// conformance window cuts it.
    pub(super) size: (u32, u32),
    pub(super) chroma: Chroma,
    /// The colours described, when the stream can be followed that far and
    /// says.
    pub(super) signal: Option<Signal>,
}

/// How the colour planes are sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Chroma {
    /// None: grey.
    Grey,
    /// Half as wide and half as tall (4:2:0).
    Quarter,
    /// Half as wide (4:2:2).
    Half,
    /// At every pixel (4:4:4).
    Full,
}

/// The colours a stream describes (its video signal type).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Signal {
    pub(super) full_range: bool,
    /// As ITU-T H.273 numbers them; 2 (unspecified) when not said.
    pub(super) primaries: u8,
    pub(super) transfer: u8,
    pub(super) matrix: u8,
}

/// What heic-rs's decoding of one such picture takes.
#[cfg(feature = "heic")]
impl Sps {
    /// The bytes a decoded picture's planes take: a 16-bit sample each,
    /// at the coded size.
    pub(super) fn planes(&self) -> u64 {
        let (w, h) = (u64::from(self.size.0), u64::from(self.size.1));
        let colour = match self.chroma {
            Chroma::Grey => 0,
            Chroma::Quarter => w.div_ceil(2) * h.div_ceil(2),
            Chroma::Half => w.div_ceil(2) * h,
            Chroma::Full => w * h,
        };
        (w * h + 2 * colour) * 2
    }

    /// The most bytes decoding one such picture takes: its planes, what the
    /// decoder keeps for each block of 4 by 4 and 8 by 8 pixels (a byte a
    /// pixel covers it), and one copy of the planes at a time: the one the
    /// last filter (the sample adaptive offset) reads from, then the planes
    /// cut to the picture when the cut starts anywhere but their top left
    /// corner (else the planes themselves are kept, rows as long as coded).
    pub(super) fn working(&self) -> u64 {
        let pixels = u64::from(self.size.0) * u64::from(self.size.1);
        self.planes() * 2 + pixels
    }
}

/// Whether `nal`, a NAL unit with its header, is a sequence parameter set of
/// the base layer, as decoders read them.
pub(super) fn is_sps(nal: &[u8]) -> bool {
    match nal {
        [first, second, ..] => {
            first >> 1 & 0x3F == 33 && (first & 1) == 0 && second >> 3 == 0
        }
        _ => false,
    }
}

/// What the sequence parameter set `nal` (a NAL unit with its header) says;
/// none when it ends before its size.
pub(super) fn read(nal: &[u8]) -> Option<Sps> {
    let rbsp = unescaped(nal.get(2..)?);
    let mut r = Bits::new(&rbsp);
    r.skip(4)?;
    let sub_layers = r.bits(3)?;
    r.skip(1)?;
    profile_tier_level(&mut r, sub_layers)?;
    r.ue()?;
    let chroma = match r.ue()? {
        0 => Chroma::Grey,
        1 => Chroma::Quarter,
        2 => Chroma::Half,
        3 => {
            // Separate colour planes are planes all the same.
            r.skip(1)?;
            Chroma::Full
        }
        _ => return None,
    };
    let size = (r.ue()?, r.ue()?);
    if size.0 == 0 || size.1 == 0 {
        return None;
    }
    Some(Sps {
        size,
        chroma,
        signal: signal(&mut r, sub_layers),
    })
}

/// The video signal type, read on from just past the size: none when the
/// stream gives none, or can't be followed that far.
fn signal(r: &mut Bits<'_>, sub_layers: u32) -> Option<Signal> {
    // The conformance window.
    if r.bit()? {
        for _ in 0..4 {
            r.ue()?;
        }
    }
    // Bit depths.
    r.ue()?;
    r.ue()?;
    let poc_bits = r.ue()?.checked_add(4)?;
    if poc_bits > 16 {
        return None;
    }
    let ordering_for_each = r.bit()?;
    let first = if ordering_for_each { 0 } else { sub_layers };
    for _ in first..=sub_layers {
        for _ in 0..3 {
            r.ue()?;
        }
    }
    // Coding and transform block sizes, transform depths.
    for _ in 0..6 {
        r.ue()?;
    }
    if r.bit()? && r.bit()? {
        scaling_lists(r)?;
    }
    // Asymmetric motion partitions, sample adaptive offset.
    r.skip(2)?;
    // PCM.
    if r.bit()? {
        r.skip(8)?;
        r.ue()?;
        r.ue()?;
        r.skip(1)?;
    }
    short_term_reference_sets(r)?;
    // Long-term reference pictures.
    if r.bit()? {
        for _ in 0..r.ue()? {
            r.skip(poc_bits + 1)?;
        }
    }
    // Temporal motion vectors, strong intra smoothing.
    r.skip(2)?;
    // The video usability information.
    if !r.bit()? {
        return None;
    }
    if r.bit()? && r.bits(8)? == 255 {
        // An aspect ratio given as width and height.
        r.skip(32)?;
    }
    if r.bit()? {
        r.skip(1)?;
    }
    if !r.bit()? {
        return None;
    }
    r.skip(3)?;
    let full_range = r.bit()?;
    let (primaries, transfer, matrix) = if r.bit()? {
        (r.bits(8)? as u8, r.bits(8)? as u8, r.bits(8)? as u8)
    } else {
        (2, 2, 2)
    };
    Some(Signal {
        full_range,
        primaries,
        transfer,
        matrix,
    })
}

/// Passes over the profile, tier and level of a stream of `sub_layers` more
/// sub-layers than one.
fn profile_tier_level(r: &mut Bits<'_>, sub_layers: u32) -> Option<()> {
    // The general profile (88 bits) and level (8).
    r.skip(96)?;
    let mut present = [(false, false); 7];
    for flags in present.iter_mut().take(sub_layers as usize) {
        *flags = (r.bit()?, r.bit()?);
    }
    if sub_layers > 0 {
        r.skip(2 * (8 - sub_layers))?;
    }
    for &(profile, level) in present.iter().take(sub_layers as usize) {
        if profile {
            r.skip(88)?;
        }
        if level {
            r.skip(8)?;
        }
    }
    Some(())
}

/// Passes over scaling list data.
fn scaling_lists(r: &mut Bits<'_>) -> Option<()> {
    for size in 0..4u32 {
        let matrices = if size == 3 { 2 } else { 6 };
        for _ in 0..matrices {
            if r.bit()? {
                let coefficients = 64.min(1 << (4 + (size << 1)));
                if size > 1 {
                    r.se()?;
                }
                for _ in 0..coefficients {
                    r.se()?;
                }
            } else {
                r.ue()?;
            }
        }
    }
    Some(())
}

/// Passes over the short-term reference picture sets.
fn short_term_reference_sets(r: &mut Bits<'_>) -> Option<()> {
    let sets = r.ue()?;
    if sets > 64 {
        return None;
    }
    // How many pictures each set refers to.
    let mut counts: Vec<u32> = Vec::with_capacity(sets as usize);
    for i in 0..sets as usize {
        let predicted = i > 0 && r.bit()?;
        if predicted {
            // From the set before: a sign and a difference, then a flag or
            // two for each picture of that set and for the set itself.
            r.skip(1)?;
            r.ue()?;
            let mut count = 0;
            for _ in 0..=counts[i - 1] {
                let used = r.bit()?;
                if used || r.bit()? {
                    count += 1;
                }
            }
            counts.push(count);
        } else {
            let (before, after) = (r.ue()?, r.ue()?);
            let count = before.checked_add(after)?;
            for _ in 0..count {
                r.ue()?;
                r.skip(1)?;
            }
            counts.push(count);
        }
    }
    Some(())
}

/// A NAL unit's payload with its emulation prevention bytes (a 3 after two
/// zeros) taken out.
fn unescaped(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for &b in payload {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// Reads bits, most significant first; every read past the end is `None`.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, at: 0 }
    }

    fn bit(&mut self) -> Option<bool> {
        let byte = self.data.get(self.at / 8)?;
        let set = byte & (0x80 >> (self.at % 8)) != 0;
        self.at += 1;
        Some(set)
    }

    fn skip(&mut self, n: u32) -> Option<()> {
        let to = self.at.checked_add(n as usize)?;
        if to > self.data.len() * 8 {
            return None;
        }
        self.at = to;
        Some(())
    }

    /// `n` bits, at most 32, as a number.
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..n {
            value = value << 1 | u32::from(self.bit()?);
        }
        Some(value)
    }

    /// An unsigned Exp-Golomb number; none past 32 bits.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let rest = self.bits(zeros)?;
        let value = (1u64 << zeros) - 1 + u64::from(rest);
        u32::try_from(value).ok()
    }

    /// A signed Exp-Golomb number.
    fn se(&mut self) -> Option<i64> {
        let k = i64::from(self.ue()?);
        Some(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Bits written one after another, as an encoder writes a parameter
    /// set.
    #[derive(Default)]
    struct Writer {
        bytes: Vec<u8>,
        len: usize,
    }

    impl Writer {
        fn bit(&mut self, set: bool) {
            if self.len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if set {
                self.bytes[self.len / 8] |= 0x80 >> (self.len % 8);
            }
            self.len += 1;
        }

        fn bits(&mut self, n: u32, value: u32) {
            for i in (0..n).rev() {
                self.bit(value >> i & 1 != 0);
            }
        }

        fn ue(&mut self, value: u32) {
            let coded = u64::from(value) + 1;
            let width = 64 - coded.leading_zeros();
            for _ in 1..width {
                self.bit(false);
            }
            for i in (0..width).rev() {
                self.bit(coded >> i & 1 != 0);
            }
        }

        fn se(&mut self, value: i32) {
            let k = if value > 0 {
                2 * value as u32 - 1
            } else {
                2 * value.unsigned_abs()
            };
            self.ue(k);
        }

        /// The NAL unit: its header, then the payload ended by its stop bit,
        /// with emulation prevention bytes put in.
        fn nal(mut self) -> Vec<u8> {
            self.bit(true);
            let mut out = vec![33 << 1, 1];
            let mut zeros = 0;
            for b in self.bytes {
                if zeros >= 2 && b <= 3 {
                    out.push(3);
                    zeros = 0;
                }
                zeros = if b == 0 { zeros + 1 } else { 0 };
                out.push(b);
            }
            out
        }
    }

    /// A short-term reference picture set: from the set before, a flag
    /// pair for each of its pictures and for itself; or pictures before and
    /// after.
    #[derive(Clone, Debug)]
    enum ReferenceSet {
        Predicted(Vec<(bool, bool)>),
        Listed(u8, u8),
    }

    /// What goes into a parameter set: every part that may come before the
    /// colours, present or not.
    #[derive(Clone, Debug)]
    struct Written {
        sub_layers: u32,
        sub_layer_flags: Vec<(bool, bool)>,
        chroma: u32,
        size: (u32, u32),
        window: Option<[u32; 4]>,
        poc_bits_less_4: u32,
        ordering_for_each: bool,
        scaling_lists: Option<Vec<Option<Vec<i32>>>>,
        pcm: bool,
        reference_sets: Vec<ReferenceSet>,
        long_term: Vec<u32>,
        vui: Option<Vui>,
    }

    /// The video usability information, as far as the colours: an aspect
    /// ratio's number, overscan, and the video signal type (full range,
    /// and primaries, transfer and matrix).
    #[derive(Clone, Copy, Debug)]
    struct Vui {
        aspect: Option<u8>,
        overscan: Option<bool>,
        video: Option<(bool, Option<Colours>)>,
    }

    /// Primaries, transfer and matrix, as H.273 numbers them.
    type Colours = (u8, u8, u8);

    fn written() -> impl Strategy<Value = Written> {
        let sub_layers = (0u32..=6).prop_flat_map(|n| {
            (
                Just(n),
                proptest::collection::vec(any::<(bool, bool)>(), n as usize),
            )
        });
        let lists = proptest::collection::vec(
            proptest::option::of(proptest::collection::vec(
                -128i32..128,
                1..4,
            )),
            20,
        );
        let sets = proptest::collection::vec(
            prop_oneof![
                proptest::collection::vec(any::<(bool, bool)>(), 0..6)
                    .prop_map(ReferenceSet::Predicted),
                (0u8..4, 0u8..4)
                    .prop_map(|(b, a)| ReferenceSet::Listed(b, a)),
            ],
            0..5,
        );
        let vui = proptest::option::of(
            (
                proptest::option::of(prop_oneof![Just(255u8), 1u8..17]),
                proptest::option::of(any::<bool>()),
                proptest::option::of((
                    any::<bool>(),
                    proptest::option::of(any::<(u8, u8, u8)>()),
                )),
            )
                .prop_map(|(aspect, overscan, video)| Vui {
                    aspect,
                    overscan,
                    video,
                }),
        );
        (
            sub_layers,
            0u32..4,
            (1u32..20_000, 1u32..20_000),
            proptest::option::of(
                any::<[u8; 4]>().prop_map(|w| w.map(u32::from)),
            ),
            0u32..13,
            any::<bool>(),
            proptest::option::of(lists),
            any::<bool>(),
            sets,
            proptest::collection::vec(0u32..65_536, 0..4),
            vui,
        )
            .prop_map(
                |(
                    (sub_layers, sub_layer_flags),
                    chroma,
                    size,
                    window,
                    poc_bits_less_4,
                    ordering_for_each,
                    scaling_lists,
                    pcm,
                    reference_sets,
                    long_term,
                    vui,
                )| Written {
                    sub_layers,
                    sub_layer_flags,
                    chroma,
                    size,
                    window,
                    poc_bits_less_4,
                    ordering_for_each,
                    scaling_lists,
                    pcm,
                    reference_sets,
                    long_term,
                    vui,
                },
            )
    }

    /// `w` as an encoder writes it (H.265 7.3.2.2, 7.3.3, 7.3.4, 7.3.7 and
    /// E.2.1), and the colours it describes.
    fn encoded(w: &Written) -> (Vec<u8>, Option<Signal>) {
        let mut out = Writer::default();
        out.bits(4, 0);
        out.bits(3, w.sub_layers);
        out.bit(true);
        // Profile, tier and level: Main, level 3.
        out.bits(8, 1);
        out.bits(32, 0x6000_0000);
        out.bits(32, 0x9000_0000);
        out.bits(16, 0);
        out.bits(8, 90);
        for &(profile, level) in &w.sub_layer_flags {
            out.bit(profile);
            out.bit(level);
        }
        if w.sub_layers > 0 {
            for _ in w.sub_layers..8 {
                out.bits(2, 0);
            }
        }
        for &(profile, level) in &w.sub_layer_flags {
            if profile {
                out.bits(32, 0x0123_4567);
                out.bits(32, 0x89AB_CDEF);
                out.bits(24, 0xF00F);
            }
            if level {
                out.bits(8, 93);
            }
        }
        out.ue(0);
        out.ue(w.chroma);
        if w.chroma == 3 {
            out.bit(false);
        }
        out.ue(w.size.0);
        out.ue(w.size.1);
        out.bit(w.window.is_some());
        for side in w.window.unwrap_or_default() {
            if w.window.is_some() {
                out.ue(side);
            }
        }
        out.ue(0);
        out.ue(2);
        out.ue(w.poc_bits_less_4);
        out.bit(w.ordering_for_each);
        let first = if w.ordering_for_each { 0 } else { w.sub_layers };
        for i in first..=w.sub_layers {
            out.ue(i + 1);
            out.ue(i);
            out.ue(0);
        }
        for value in [0, 3, 0, 3, 1, 2] {
            out.ue(value);
        }
        out.bit(w.scaling_lists.is_some());
        if let Some(lists) = &w.scaling_lists {
            out.bit(true);
            let mut list = lists.iter();
            for size in 0..4u32 {
                for _ in (0..6).step_by(if size == 3 { 3 } else { 1 }) {
                    match list.next().cloned().flatten() {
                        Some(deltas) => {
                            out.bit(true);
                            let n = 64.min(1usize << (4 + (size << 1)));
                            if size > 1 {
                                out.se(deltas[0]);
                            }
                            for i in 0..n {
                                out.se(deltas[i % deltas.len()]);
                            }
                        }
                        None => {
                            out.bit(false);
                            out.ue(0);
                        }
                    }
                }
            }
        }
        out.bit(true);
        out.bit(true);
        out.bit(w.pcm);
        if w.pcm {
            out.bits(4, 7);
            out.bits(4, 7);
            out.ue(0);
            out.ue(1);
            out.bit(true);
        }
        out.ue(w.reference_sets.len() as u32);
        let mut counts: Vec<u32> = Vec::new();
        for (i, set) in w.reference_sets.iter().enumerate() {
            match set {
                ReferenceSet::Predicted(flags) if i > 0 => {
                    out.bit(true);
                    out.bit(false);
                    out.ue(0);
                    let mut count = 0;
                    for j in 0..=counts[i - 1] as usize {
                        let (used, use_delta) =
                            flags.get(j).copied().unwrap_or((true, true));
                        out.bit(used);
                        if !used {
                            out.bit(use_delta);
                        }
                        count += u32::from(used || use_delta);
                    }
                    counts.push(count);
                }
                set => {
                    if i > 0 {
                        out.bit(false);
                    }
                    let (before, after) = match set {
                        ReferenceSet::Listed(b, a) => {
                            (u32::from(*b), u32::from(*a))
                        }
                        ReferenceSet::Predicted(_) => (1, 0),
                    };
                    out.ue(before);
                    out.ue(after);
                    for k in 0..before + after {
                        out.ue(k);
                        out.bit(k % 2 == 0);
                    }
                    counts.push(before + after);
                }
            }
        }
        out.bit(!w.long_term.is_empty());
        if !w.long_term.is_empty() {
            out.ue(w.long_term.len() as u32);
            for &lsb in &w.long_term {
                let bits = w.poc_bits_less_4 + 4;
                out.bits(bits, lsb & ((1 << bits) - 1));
                out.bit(true);
            }
        }
        out.bit(true);
        out.bit(true);
        let mut signal = None;
        out.bit(w.vui.is_some());
        if let Some(Vui {
            aspect,
            overscan,
            video,
        }) = w.vui
        {
            out.bit(aspect.is_some());
            if let Some(idc) = aspect {
                out.bits(8, u32::from(idc));
                if idc == 255 {
                    out.bits(16, 4);
                    out.bits(16, 3);
                }
            }
            out.bit(overscan.is_some());
            if let Some(appropriate) = overscan {
                out.bit(appropriate);
            }
            out.bit(video.is_some());
            if let Some((full_range, colours)) = video {
                out.bits(3, 5);
                out.bit(full_range);
                out.bit(colours.is_some());
                let (primaries, transfer, matrix) =
                    colours.unwrap_or((2, 2, 2));
                if colours.is_some() {
                    out.bits(8, u32::from(primaries));
                    out.bits(8, u32::from(transfer));
                    out.bits(8, u32::from(matrix));
                }
                signal = Some(Signal {
                    full_range,
                    primaries,
                    transfer,
                    matrix,
                });
            }
            // What follows the colours: no chroma location, the rest off.
            for _ in 0..6 {
                out.bit(false);
            }
        }
        // No extensions.
        out.bit(false);
        (out.nal(), signal)
    }

    fn chroma_of(idc: u32) -> Chroma {
        [Chroma::Grey, Chroma::Quarter, Chroma::Half, Chroma::Full]
            [idc as usize]
    }

    proptest! {
        /// Whatever comes before them, the size and the colours written
        /// are the ones read; cut anywhere past the size, a parameter set
        /// keeps its size.
        #[test]
        fn what_is_written_is_read(
            w in written(),
            cut in any::<prop::sample::Index>(),
        ) {
            let (nal, signal) = encoded(&w);
            let want = Sps {
                size: w.size,
                chroma: chroma_of(w.chroma),
                signal,
            };
            prop_assert!(is_sps(&nal));
            prop_assert_eq!(read(&nal), Some(want));
            // Cut: the size, when it was all there, and colours only when
            // they were.
            let cut = &nal[..cut.index(nal.len())];
            if let Some(sps) = read(cut) {
                prop_assert_eq!(sps.size, w.size);
                prop_assert!(sps.signal.is_none() || sps.signal == signal);
            }
        }
    }

    #[test]
    fn a_unit_of_another_kind_or_layer_is_not_a_parameter_set() {
        let (nal, _) = encoded(&Written {
            sub_layers: 0,
            sub_layer_flags: Vec::new(),
            chroma: 1,
            size: (64, 32),
            window: None,
            poc_bits_less_4: 0,
            ordering_for_each: true,
            scaling_lists: None,
            pcm: false,
            reference_sets: Vec::new(),
            long_term: Vec::new(),
            vui: None,
        });
        assert!(is_sps(&nal));
        // A picture parameter set; the same unit in layer 1.
        assert!(!is_sps(&[34 << 1, 1, nal[2]]));
        assert!(!is_sps(&[nal[0], 1 << 3 | 1, nal[2]]));
        assert_eq!(read(&nal[..4]), None, "cut before its size");
    }
}
