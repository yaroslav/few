//! A PDF's page labels: how it numbers its pages its own way (`i`, `ii`, then
//! `1`; `A-1`). Read once, without recursion and within bounds.

use std::collections::HashSet;

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::dict::keys::{
    KIDS, NUMS, P, PAGE_LABELS, S, ST,
};
use hayro::hayro_syntax::object::{
    Dict, MaybeRef, Name, Object, ObjectIdentifier,
};

use crate::outline::resolved;
use crate::strings::text_string;

/// The most nodes of the labels' number tree looked at.
const MAX_LABEL_NODES: usize = 4096;

/// The most pairs of the number tree looked at, kept as ranges or not.
const MAX_LABEL_PAIRS: usize = 1 << 16;

/// The most characters of a range's prefix kept.
const MAX_PREFIX_CHARS: usize = 64;

/// The largest number written in roman numerals; past it, in figures.
const MAX_ROMAN: u32 = 3999;

/// The most times a letter is repeated (`AAA` is 3); past it, the number in
/// figures.
const MAX_LETTERS: u32 = 64;

/// The labels of a PDF's pages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PageLabels {
    /// Sorted by their first page.
    ranges: Vec<LabelRange>,
}

/// Labels from a page on: a prefix and a number in a style, counting from
/// `first`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LabelRange {
    from: u32,
    style: Option<LabelStyle>,
    prefix: Box<str>,
    first: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LabelStyle {
    Decimal,
    UpperRoman,
    LowerRoman,
    UpperLetters,
    LowerLetters,
}

impl PageLabels {
    /// Read from `pdf`'s catalog's `/PageLabels`, for its `pages` pages: the
    /// number tree's `/Nums` and `/Kids`, a node met before, or past
    /// [`MAX_LABEL_NODES`], no further, and no pair past [`MAX_LABEL_PAIRS`];
    /// ranges starting past the last page left out, their labels never read.
    pub(crate) fn read(pdf: &Pdf, pages: u32) -> PageLabels {
        let xref = pdf.xref();
        let Some(root) = xref
            .get::<Dict<'_>>(xref.root_id())
            .and_then(|catalog| catalog.get::<Dict<'_>>(PAGE_LABELS))
        else {
            return PageLabels::default();
        };
        let mut seen: HashSet<ObjectIdentifier> = HashSet::new();
        if let Some(id) = root.obj_id() {
            seen.insert(id);
        }
        let mut stack = vec![root];
        let (mut nodes, mut looked) = (0, 0);
        let mut ranges: Vec<LabelRange> = Vec::new();
        'nodes: while let Some(node) = stack.pop() {
            nodes += 1;
            if nodes > MAX_LABEL_NODES {
                break;
            }
            if let Some(nums) =
                node.get::<hayro::hayro_syntax::object::Array<'_>>(NUMS)
            {
                let mut pairs = nums.raw_iter();
                while let (Some(key), Some(value)) =
                    (pairs.next(), pairs.next())
                {
                    looked += 1;
                    if looked > MAX_LABEL_PAIRS {
                        break 'nodes;
                    }
                    let Some(Object::Number(key)) = resolved(key, xref)
                    else {
                        continue;
                    };
                    let Some(from) = u32::try_from(key.as_i64())
                        .ok()
                        .filter(|&from| from < pages)
                    else {
                        continue;
                    };
                    if let Some(Object::Dict(label)) = resolved(value, xref) {
                        ranges.push(range(from, &label, pages));
                    }
                }
            }
            if let Some(kids) =
                node.get::<hayro::hayro_syntax::object::Array<'_>>(KIDS)
            {
                // No more than the nodes left to look at.
                let room =
                    MAX_LABEL_NODES.saturating_sub(nodes + stack.len());
                let kids: Vec<Dict<'_>> = kids
                    .raw_iter()
                    .take(room)
                    .filter_map(|kid| match kid {
                        MaybeRef::Ref(at) => {
                            let id = ObjectIdentifier::from(at);
                            seen.insert(id)
                                .then(|| xref.get::<Dict<'_>>(id))
                                .flatten()
                        }
                        MaybeRef::NotRef(Object::Dict(kid)) => Some(kid),
                        MaybeRef::NotRef(_) => None,
                    })
                    .collect();
                // The first kid read first.
                stack.extend(kids.into_iter().rev());
            }
        }
        // In key order; of two ranges from one page, the first read.
        ranges.sort_by_key(|range| range.from);
        ranges.dedup_by_key(|range| range.from);
        PageLabels { ranges }
    }

    /// Page `page`'s label, when the PDF numbers it its own way: `None`
    /// without labels, for a page no range covers, for an empty label, or
    /// when the label is `page + 1` written plainly.
    pub(crate) fn label(&self, page: u32) -> Option<String> {
        let at = self.ranges.partition_point(|range| range.from <= page);
        let range = self.ranges.get(at.checked_sub(1)?)?;
        let n = range.first.saturating_add(page - range.from);
        let mut label = range.prefix.to_string();
        match range.style {
            None => {}
            Some(LabelStyle::Decimal) => label.push_str(&n.to_string()),
            Some(LabelStyle::UpperRoman) => {
                label.push_str(&roman(n).to_uppercase())
            }
            Some(LabelStyle::LowerRoman) => label.push_str(&roman(n)),
            Some(LabelStyle::UpperLetters) => {
                label.push_str(&letters(n).to_uppercase())
            }
            Some(LabelStyle::LowerLetters) => label.push_str(&letters(n)),
        }
        let plain = u64::from(page) + 1;
        (!label.is_empty() && label != plain.to_string()).then_some(label)
    }
}

/// A range from page `from` as the label dictionary `label` says it, for a
/// file of `pages` pages.
fn range(from: u32, label: &Dict<'_>, pages: u32) -> LabelRange {
    let style = match label.get::<Name<'_>>(S).as_deref() {
        Some(b"D") => Some(LabelStyle::Decimal),
        Some(b"R") => Some(LabelStyle::UpperRoman),
        Some(b"r") => Some(LabelStyle::LowerRoman),
        Some(b"A") => Some(LabelStyle::UpperLetters),
        Some(b"a") => Some(LabelStyle::LowerLetters),
        _ => None,
    };
    let prefix: String = label
        .get::<hayro::hayro_syntax::object::String<'_>>(P)
        .and_then(|prefix| text_string(prefix.as_bytes(), MAX_PREFIX_CHARS))
        .unwrap_or_default();
    // So the last page's number still fits.
    let most = f64::from(u32::MAX - pages);
    let first = label
        .get::<f64>(ST)
        .filter(|start| start.is_finite())
        .map_or(1, |start| start.clamp(1.0, most) as u32);
    LabelRange {
        from,
        style,
        prefix: prefix.into_boxed_str(),
        first,
    }
}

/// `n` in lower-case roman numerals; past 3999, in figures.
fn roman(n: u32) -> String {
    if n == 0 || n > MAX_ROMAN {
        return n.to_string();
    }
    const STEPS: [(u32, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut left = n;
    let mut out = String::new();
    for (value, written) in STEPS {
        while left >= value {
            out.push_str(written);
            left -= value;
        }
    }
    out
}

/// `n` in lower-case letters as the standard writes them: `a` to `z`, then
/// `aa` to `zz`, then `aaa`; past 64 letters, in figures.
fn letters(n: u32) -> String {
    let Some(at) = n.checked_sub(1) else {
        return n.to_string();
    };
    let times = at / 26 + 1;
    if times > MAX_LETTERS {
        return n.to_string();
    }
    let letter = char::from(b'a' + (at % 26) as u8);
    std::iter::repeat_n(letter, times as usize).collect()
}
