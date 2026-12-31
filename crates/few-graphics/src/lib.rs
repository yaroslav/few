//! Graphics protocol encoders: pixels in, terminal bytes out. No terminal
//! I/O.

mod crop;
mod diacritics;
mod iterm2;
mod kitty;
mod sixel;
mod tmux;

pub use iterm2::{
    FileSize, Iterm2Error, Iterm2Image, iterm2_file, iterm2_file_len,
    iterm2_image,
};
pub use kitty::{
    KITTY_FILE_QUERY_ID, KittyCells, KittyError, KittyImage, KittyReply,
    MAX_SIDE_PX, RawPixels, SendError, Transfer, is_placeholder,
    kitty_delete, kitty_file_query, kitty_query, kitty_query_ok, kitty_reply,
    kitty_store_query, kitty_transmit,
};
pub use sixel::{SixelError, SixelImage, sixel_image};
pub use tmux::tmux_wrap;

/// A terminal graphics protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Protocol {
    /// The kitty graphics protocol (kitty, Ghostty).
    Kitty,
    /// The iTerm2 inline image protocol.
    Iterm2,
    /// Sixel graphics.
    Sixel,
}

impl Protocol {
    /// The protocol's name as shown to the user.
    pub fn name(self) -> &'static str {
        match self {
            Protocol::Kitty => "kitty",
            Protocol::Iterm2 => "iTerm2",
            Protocol::Sixel => "sixel",
        }
    }
}
