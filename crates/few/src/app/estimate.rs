//! The line count of a file whose lines are still being counted, as the
//! gutter, the status row and the scrollbar size themselves meanwhile.

use few_doc::{BlockId, Document};

/// What is known about a file's line count while its lines are being counted.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct LineEstimate {
    /// The last line count seen, so the scrollbar's estimate never falls
    /// below it while a grown file is recounted.
    last_count: Option<u64>,
    /// Average bytes per line, estimated once from the screen where the
    /// scrollbar or gutter first needed it, until the lines are counted.
    line_bytes: Option<f64>,
}

impl LineEstimate {
    /// For the gutter and the status `lines` slot: the real count, else the
    /// last one seen (a grown file is being recounted), else the estimate
    /// from the bytes per line, else unknown.
    #[must_use]
    pub(super) fn for_gutter(&self, doc: &dyn Document) -> Option<u64> {
        doc.total_lines().or(self.last_count).or_else(|| {
            let per_line = self.line_bytes?;
            Some(estimated_lines(doc.len_bytes(), per_line, None))
        })
    }

    /// Remembers a known count; while it is pending and none was ever seen,
    /// takes the bytes per line from the (at most `height`) lines from `top`.
    pub(super) fn observe(
        &mut self,
        doc: &dyn Document,
        top: BlockId,
        height: u16,
    ) {
        match doc.total_lines() {
            Some(n) => self.last_count = Some(n),
            None if self.line_bytes.is_none()
                && self.last_count.is_none() =>
            {
                self.line_bytes =
                    first_screen_bytes_per_line(doc, top, height);
            }
            None => {}
        }
    }

    /// For the scrollbar thumb: the real count (remembered), else the
    /// estimate, never below the last count seen. Fills the bytes per line
    /// from the (at most `height`) lines from `top` when still unknown (1
    /// for an empty document).
    pub(super) fn for_scrollbar(
        &mut self,
        doc: &dyn Document,
        top: BlockId,
        height: u16,
    ) -> u64 {
        if let Some(n) = doc.total_lines() {
            self.last_count = Some(n);
            return n;
        }
        let per_line = *self.line_bytes.get_or_insert_with(|| {
            first_screen_bytes_per_line(doc, top, height).unwrap_or(1.0)
        });
        estimated_lines(doc.len_bytes(), per_line, self.last_count)
    }
}

/// The bytes of block `id`, `(start, end)`, from the document's fractions.
pub(super) fn block_bytes(doc: &dyn Document, id: BlockId) -> (f64, f64) {
    let len = doc.len_bytes() as f64;
    let start = doc.prev(id).map_or(0.0, |b| doc.fraction(b));
    (start * len, doc.fraction(id) * len)
}

/// The line count estimated from the bytes per line. A file only grows
/// while it is recounted: never fewer than the last count seen.
fn estimated_lines(
    len_bytes: u64,
    per_line: f64,
    last_count: Option<u64>,
) -> u64 {
    let estimate = (len_bytes as f64 / per_line).round() as u64;
    estimate.max(last_count.unwrap_or(0))
}

/// The average bytes of the (at most `height`) lines from `top`
/// on, from which the line count is estimated until the lines are counted
/// (at least 1). Needs no layout, so the gutter can use it too. `None` for an
/// empty document.
fn first_screen_bytes_per_line(
    doc: &dyn Document,
    top: BlockId,
    height: u16,
) -> Option<f64> {
    let mut sum = 0.0;
    let mut n = 0u32;
    let mut at = Some(top);
    while let Some(id) = at.filter(|_| n < u32::from(height.max(1))) {
        let (start, end) = block_bytes(doc, id);
        sum += end - start;
        n += 1;
        at = doc.next(id);
    }
    (n > 0).then(|| (sum / f64::from(n)).max(1.0))
}
