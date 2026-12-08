//! Terminal side of `few`: composed frames and their links, the output
//! stage that writes them to the terminal as a minimal cell diff, and the
//! input decoder.

#![warn(missing_docs)]

mod frame;
mod guard;
mod input;
mod links;
mod modes;
mod osc;
mod output;
mod picture;
pub mod platform;
mod seq;

pub use frame::{Frame, Graphic};
pub use guard::{
    TerminalGuard, mark_thread_recoverable, recover_caught_panics,
    restore_before_aborts, take_recovered_panics,
};
pub use input::{
    Decoder, ESC_TIMEOUT, Input, KeyCode, KeyEvent, Mods, MouseEvent, Reply,
    STALE_TIMEOUT,
};
pub use links::{LINK_CLOSE, Link, LinkRef, Links, link_open};
pub use modes::{
    ModeConfig, MouseMode, ProgramState, TITLE_RESTORE,
    program_status_sequence, progress_busy_sequence, progress_clear_sequence,
    progress_sequence, progress_supported,
};
pub use osc::{COLOR_QUERY, parse_osc_color, title_sequence};
pub use output::{OutputStage, SYNC_BEGIN, SYNC_END, Shift, Stats, cursor};
pub use picture::{Layer, Picture, Slicer};
pub use seq::{
    CELL_SIZE_QUERY, DEVICE_ATTRIBUTES_QUERY, ERASE_TO_EOL, HIDE_CURSOR,
    SGR_RESET, SHOW_CURSOR, XTVERSION_QUERY,
};
