//! A list's markers: bullets, or numbers as an `ol` counts them (`start`,
//! `reversed`, `type`, an item's `value`), right-aligned to the list's
//! widest; a task item's check box in their place.

use few_doc::look::Marker;

use super::inline::is_space;
use crate::tree::{NodeId, NodeKind, Tree};

/// How an ordered list writes its numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Numbering {
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
}

/// An open list: what marks its items, and the number the next one takes.
#[derive(Clone, Debug)]
pub(crate) struct List {
    /// How many lists hold it (0 for a list in none): its bullet.
    pub depth: u8,
    numbered: Option<Numbered>,
}

#[derive(Clone, Debug)]
struct Numbered {
    numbering: Numbering,
    next: i64,
    step: i64,
    /// The widest number of its items, when every number is written in digits
    /// and none is negative; else the widest label's length, which labels are
    /// padded to.
    widest: Widest,
}

#[derive(Clone, Copy, Debug)]
enum Widest {
    Number(u32),
    Label(usize),
}

impl List {
    /// A list of bullets, held by `depth` lists.
    pub(crate) fn bullets(depth: u8) -> List {
        List {
            depth,
            numbered: None,
        }
    }

    /// The ordered list `ol`, held by `depth` lists: its numbering found, and
    /// its widest number from the items it holds directly.
    pub(crate) fn ordered(tree: &Tree, ol: NodeId, depth: u8) -> List {
        let numbering = match tree.attr(ol, "type").map(str::trim) {
            Some("a") => Numbering::LowerAlpha,
            Some("A") => Numbering::UpperAlpha,
            Some("i") => Numbering::LowerRoman,
            Some("I") => Numbering::UpperRoman,
            _ => Numbering::Decimal,
        };
        let items =
            tree.children(ol).filter(|&c| tree.is_html(c, "li")).count();
        let reversed = tree.attr(ol, "reversed").is_some();
        let start = tree
            .attr(ol, "start")
            .and_then(integer)
            .unwrap_or(if reversed { items as i64 } else { 1 });
        let mut numbered = Numbered {
            numbering,
            next: start,
            step: if reversed { -1 } else { 1 },
            widest: Widest::Number(0),
        };
        // Count the items once to find the widest; the counting starts over
        // for the items.
        let mut counting = numbered.clone();
        let mut digits = numbering == Numbering::Decimal;
        let (mut most, mut longest) = (0u32, 0usize);
        for li in tree.children(ol).filter(|&c| tree.is_html(c, "li")) {
            let n = counting.take(tree, li);
            digits &= (0..=i64::from(u32::MAX)).contains(&n);
            if let Ok(n) = u32::try_from(n) {
                most = most.max(n);
            }
            longest = longest.max(label(numbering, n).len());
        }
        numbered.widest = if digits {
            Widest::Number(most)
        } else {
            Widest::Label(longest)
        };
        List {
            depth,
            numbered: Some(numbered),
        }
    }

    /// The marker of its next item, `li`.
    pub(crate) fn marker(&mut self, tree: &Tree, li: NodeId) -> Marker {
        let Some(numbered) = &mut self.numbered else {
            return Marker::Bullet;
        };
        let n = numbered.take(tree, li);
        match (numbered.widest, u32::try_from(n)) {
            (Widest::Number(widest), Ok(n))
                if numbered.numbering == Numbering::Decimal =>
            {
                Marker::Number {
                    n,
                    widest: widest.max(n),
                }
            }
            (widest, _) => {
                let label = label(numbered.numbering, n);
                let width = match widest {
                    Widest::Label(width) => width,
                    Widest::Number(_) => 0,
                };
                Marker::Text(format!("{label:>width$}").into_boxed_str())
            }
        }
    }
}

impl Numbered {
    /// The number `li` takes (its `value`, else the next), moving on from it.
    fn take(&mut self, tree: &Tree, li: NodeId) -> i64 {
        let n = tree
            .attr(li, "value")
            .and_then(integer)
            .unwrap_or(self.next);
        self.next = n.saturating_add(self.step);
        n
    }
}

/// The check box task item `li` starts with, and whether it is ticked:
/// GitHub's `<input type="checkbox">` right in the item, or pandoc's in a
/// `label`. White space and the `label`, `p` or `span` around it are passed;
/// anything else first makes it no task.
pub(crate) fn task_box(tree: &Tree, li: NodeId) -> Option<(NodeId, bool)> {
    let mut next = tree.first_child(li);
    while let Some(n) = next {
        match tree.kind(n) {
            NodeKind::Text
                if tree.text(n).unwrap_or("").bytes().all(is_space) => {}
            NodeKind::Element if tree.is_html(n, "input") => {
                let checkbox = tree.attr(n, "type").is_some_and(|t| {
                    t.trim().eq_ignore_ascii_case("checkbox")
                });
                return checkbox
                    .then(|| (n, tree.attr(n, "checked").is_some()));
            }
            NodeKind::Element
                if ["label", "p", "span"]
                    .into_iter()
                    .any(|name| tree.is_html(n, name)) =>
            {
                next = tree.first_child(n);
                continue;
            }
            NodeKind::Document | NodeKind::Other => {}
            _ => return None,
        }
        next = tree.next_sibling(n);
    }
    None
}

/// An attribute's integer, as HTML reads one: white space, a sign, digits;
/// what follows left out.
fn integer(value: &str) -> Option<i64> {
    let value = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (negative, digits) = match value.as_bytes().first() {
        Some(b'-') => (true, &value[1..]),
        Some(b'+') => (false, &value[1..]),
        _ => (false, value),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    let n: i64 = digits[..end].parse().ok()?;
    Some(if negative { -n } else { n })
}

/// Number `n`'s label in `numbering`, with its dot: `3.`, `c.`, `iii.`.
/// Letters and roman numerals fall back to digits where they can't write `n`.
fn label(numbering: Numbering, n: i64) -> String {
    let written = match numbering {
        Numbering::LowerAlpha | Numbering::UpperAlpha if n > 0 => {
            let mut letters = Vec::new();
            let mut k = n;
            while k > 0 {
                k -= 1;
                letters.push(b'a' + (k % 26) as u8);
                k /= 26;
            }
            letters.reverse();
            let lower = String::from_utf8(letters).unwrap_or_default();
            if numbering == Numbering::UpperAlpha {
                lower.to_ascii_uppercase()
            } else {
                lower
            }
        }
        Numbering::LowerRoman | Numbering::UpperRoman
            if (1..4000).contains(&n) =>
        {
            let upper = roman(n);
            if numbering == Numbering::LowerRoman {
                upper.to_ascii_lowercase()
            } else {
                upper
            }
        }
        _ => n.to_string(),
    };
    format!("{written}.")
}

/// `n` (1 to 3999) in roman numerals.
fn roman(mut n: i64) -> String {
    const NUMERALS: [(i64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (value, numeral) in NUMERALS {
        while n >= value {
            out.push_str(numeral);
            n -= value;
        }
    }
    out
}
