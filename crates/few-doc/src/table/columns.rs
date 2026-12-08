//! The columns of a table: how wide each is, only ever wider, which align
//! right, and whether rules run between the rows; or, for a framed table,
//! its grid.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::grid::Grid;

/// The columns of one table, shared by all its rows: how wide each is, in
/// cells, and which align right. A column only ever gets wider, up to the
/// cap it widens under; rows are laid out in the widths they have when they
/// are laid out, and a frame takes them once ([`TableColumns::shown`]).
///
/// It also keeps whether the table's rows are ruled, a decision a viewer
/// makes for the whole table ([`TableColumns::set_ruled`]) and that goes
/// when the columns are decided again.
///
/// A framed table's columns hold its [`Grid`] instead, which decides all of
/// that for itself ([`TableColumns::framed`]).
pub struct TableColumns {
    state: Mutex<State>,
    /// Moves on with every change, always under the lock.
    generation: AtomicU32,
    ruled: AtomicBool,
    grid: Option<Box<Grid>>,
}

struct State {
    widths: Vec<u16>,
    right_aligned: Vec<bool>,
}

/// `width` under `cap` (0: no limit), at least one cell.
fn capped(width: u16, cap: u16) -> u16 {
    let width = if cap == 0 { width } else { width.min(cap) };
    width.max(1)
}

impl TableColumns {
    /// Columns of these widths; those whose flag is set align right (the
    /// columns past the flags align left).
    #[must_use]
    pub fn new(widths: Vec<u16>, right_aligned: Vec<bool>) -> TableColumns {
        TableColumns {
            state: Mutex::new(State {
                widths,
                right_aligned,
            }),
            generation: AtomicU32::new(0),
            ruled: AtomicBool::new(false),
            grid: None,
        }
    }

    /// The columns of the framed table `grid`: its rows are laid out and
    /// drawn as it decides, with a border round them.
    #[must_use]
    pub fn framed(grid: Grid) -> TableColumns {
        TableColumns {
            grid: Some(Box::new(grid)),
            ..TableColumns::new(Vec::new(), Vec::new())
        }
    }

    /// The grid of a framed table; `None` for any other.
    #[must_use]
    pub fn grid(&self) -> Option<&Grid> {
        self.grid.as_deref()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Moves on with every change of the widths or the alignment.
    #[must_use]
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    /// How many columns there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().widths.len()
    }

    /// Whether there are no columns.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether column `column` aligns right; false past the columns.
    #[must_use]
    pub fn right_aligned(&self, column: usize) -> bool {
        self.lock()
            .right_aligned
            .get(column)
            .copied()
            .unwrap_or(false)
    }

    /// Widens each column `i` to `natural[i]` when that is wider, but never
    /// past `cap` (0: no limit), adding columns (aligned left) for cells
    /// past the last; whether any column changed.
    pub fn widen(&self, natural: &[u16], cap: u16) -> bool {
        let mut state = self.lock();
        let mut changed = false;
        for (i, &want) in natural.iter().enumerate() {
            let want = capped(want, cap);
            match state.widths.get_mut(i) {
                Some(width) if *width >= want => {}
                Some(width) => {
                    *width = want;
                    changed = true;
                }
                None => {
                    state.widths.push(want);
                    changed = true;
                }
            }
        }
        // Moved while the lock is held, so a snapshot's generation names
        // exactly the widths it took.
        if changed {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        drop(state);
        changed
    }

    /// The columns as a frame shows them under `cap` (0: no limit): each
    /// width at most the cap and at least one cell into `widths`, and
    /// whether each aligns right into `right_aligned`; their generation.
    pub fn shown(
        &self,
        cap: u16,
        widths: &mut Vec<u16>,
        right_aligned: &mut Vec<bool>,
    ) -> u32 {
        let state = self.lock();
        widths.clear();
        widths.extend(state.widths.iter().map(|&w| capped(w, cap)));
        right_aligned.clear();
        right_aligned.extend(
            (0..state.widths.len())
                .map(|i| state.right_aligned.get(i) == Some(&true)),
        );
        self.generation.load(Ordering::Acquire)
    }

    /// The widths of the first `cells` columns under `cap` (a column past
    /// the last one cell wide), with their generation: what a row is laid
    /// out in.
    pub(crate) fn widths_for(
        &self,
        cells: usize,
        cap: u16,
    ) -> (Vec<u16>, u32) {
        let state = self.lock();
        let widths = (0..cells)
            .map(|i| capped(state.widths.get(i).copied().unwrap_or(1), cap))
            .collect();
        (widths, self.generation.load(Ordering::Acquire))
    }

    /// Decided again from scratch (the source was written anew): these
    /// widths and alignment, narrower ones included, and the rows not ruled.
    pub fn restart(&self, widths: Vec<u16>, right_aligned: Vec<bool>) {
        let mut state = self.lock();
        *state = State {
            widths,
            right_aligned,
        };
        self.ruled.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether the table's rows are ruled: laid out with a rule under each
    /// ([`TableOpts::rules`](crate::TableOpts::rules)).
    #[must_use]
    pub fn ruled(&self) -> bool {
        self.ruled.load(Ordering::Acquire)
    }

    /// Rules the table's rows, or no longer; whether that changed it. A
    /// viewer rules them once a row is taller than one line, so the rows'
    /// spacing stays even, and decides again when the rows' heights may
    /// change otherwise (long cells wrapped or cut).
    pub fn set_ruled(&self, ruled: bool) -> bool {
        self.ruled.swap(ruled, Ordering::AcqRel) != ruled
    }
}

impl fmt::Debug for TableColumns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.lock();
        f.debug_struct("TableColumns")
            .field("widths", &state.widths)
            .field("right_aligned", &state.right_aligned)
            .field("generation", &self.generation())
            .field("ruled", &self.ruled())
            .field("grid", &self.grid)
            .finish()
    }
}
