//! The size of the page a JB2 mask's stream draws its shapes on, read as
//! djvu-rs reads it before it makes that page: the stream's first numbers,
//! through djvu-rs's own ZP coder.

use djvu_zp::ZpDecoder;

/// The width and height the JB2 page stream `data` says its page has, as
/// djvu-rs reads them before it makes the page (a side of 0 is 200); none
/// when it makes no page of them: the stream too short for its coder, or
/// its reserved bit set.
pub(crate) fn page_size(data: &[u8]) -> Option<(u64, u64)> {
    let mut zp = ZpDecoder::new(data).ok()?;
    let mut record_type = Numbers::new();
    let mut inherited = Numbers::new();
    let mut size = Numbers::new();
    // A record of how many shapes it takes from a dictionary may come
    // first, then the record starting the page.
    if record_type.read(&mut zp, 0, 11) == 9 {
        inherited.read(&mut zp, 0, 262_142);
        record_type.read(&mut zp, 0, 11);
    }
    let mut side = || match size.read(&mut zp, 0, 262_142) {
        0 => 200,
        side => side as u64,
    };
    let width = side();
    let height = side();
    let mut reserved = 0;
    (!zp.decode_bit(&mut reserved)).then_some((width, height))
}

/// The contexts djvu-rs codes one kind of number with: a binary tree of
/// them, grown as the coder walks it (node 0 unused, 1 the root), each node's
/// children on its left and right.
struct Numbers {
    context: Vec<u8>,
    children: Vec<[u32; 2]>,
}

impl Numbers {
    fn new() -> Numbers {
        Numbers {
            context: vec![0, 0],
            children: vec![[0, 0], [0, 0]],
        }
    }

    /// The node under `node` on the side `right` says, made when it is
    /// walked to first.
    fn child(&mut self, node: usize, right: bool) -> usize {
        let side = usize::from(right);
        if self.children[node][side] == 0 {
            self.children[node][side] = self.context.len() as u32;
            self.context.push(0);
            self.children.push([0, 0]);
        }
        self.children[node][side] as usize
    }

    /// The next number, from `low` to `high`, as djvu-rs reads one: its
    /// sign, then a range doubled until it holds the number, then halved
    /// down to it.
    fn read(&mut self, zp: &mut ZpDecoder<'_>, low: i32, high: i32) -> i32 {
        let (mut low, mut high) = (low, high);
        let mut negative = false;
        let mut cutoff: i32 = 0;
        let mut phase = 1;
        let mut range = u32::MAX;
        let mut node = 1;
        while range != 1 {
            let decision = if low >= cutoff {
                true
            } else if high >= cutoff {
                zp.decode_bit(&mut self.context[node])
            } else {
                false
            };
            node = self.child(node, decision);
            match phase {
                1 => {
                    negative = !decision;
                    if negative {
                        (low, high) = (-high - 1, -low - 1);
                    }
                    phase = 2;
                    cutoff = 1;
                }
                2 if decision => cutoff = cutoff * 2 + 1,
                2 => {
                    phase = 3;
                    range = ((cutoff + 1) / 2) as u32;
                    if range == 1 {
                        cutoff = 0;
                    } else {
                        cutoff -= (range / 2) as i32;
                    }
                }
                _ => {
                    range = (range / 2).max(1);
                    if range != 1 {
                        let step = (range / 2) as i32;
                        cutoff += if decision { step } else { -step };
                    } else if !decision {
                        cutoff -= 1;
                    }
                }
            }
        }
        if negative { -cutoff - 1 } else { cutoff }
    }
}

#[cfg(test)]
mod tests {
    use djvu_rs::Bitmap;
    use djvu_rs::jb2_encode::{encode_jb2_dict, encode_jb2_dict_with_shared};
    use proptest::prelude::*;

    use super::page_size;

    /// A page `width` by `height` with a few marks on it.
    fn marked(width: u32, height: u32, marks: &[(u32, u32)]) -> Bitmap {
        let mut page = Bitmap::new(width, height);
        for &(x, y) in marks {
            for dy in 0..3 {
                for dx in 0..3 {
                    let (x, y) = (x % width + dx, y % height + dy);
                    if x < width && y < height {
                        page.set_black(x, y);
                    }
                }
            }
        }
        page
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        #[test]
        fn the_size_read_is_the_size_written(
            (width, height) in (1u32..70_000, 1u32..2_000).prop_map(
                // Pages of 4 megapixels at most.
                |(width, height)| (width, height.min((4 << 20) / width)),
            ),
            marks in prop::collection::vec((0u32..70_000, 0u32..2_000), 0..6),
            shared in any::<bool>(),
        ) {
            let page = marked(width, height, &marks);
            let stream = if shared {
                let shape = marked(3, 3, &[(0, 0)]);
                encode_jb2_dict_with_shared(&page, &[shape])
            } else {
                encode_jb2_dict(&page)
            };
            prop_assert_eq!(
                page_size(&stream),
                Some((u64::from(width), u64::from(height)))
            );
        }
    }

    #[test]
    fn a_stream_too_short_for_its_coder_has_no_page() {
        assert_eq!(page_size(&[]), None);
        assert_eq!(page_size(&[0]), None);
    }
}
