//! Pure drawing functions: each paints into a [`few_term::Frame`] and keeps
//! to the area it is given. The app state machine decides what to draw where.

mod fade;
mod image;
mod overlay;
mod palette;
mod scrollbar;
mod status;
mod table;
#[cfg(test)]
pub(crate) mod test_support;
mod text;
mod viewport_widget;

pub use fade::{Edges, apply_edge_fade, fade_sides, stripe_colour};
pub use image::{
    Cannot, ImageLook, draw_image, draw_lead, draw_page, draw_unshown,
    draw_unshown_part,
};
pub use overlay::{
    box_max_scroll, contents_indent, draw_contents, draw_help, draw_info,
};
pub(crate) use palette::Role;
pub use palette::{Rgb, TermColors};
pub use scrollbar::{draw_scrollbar, thumb_len, thumb_top};
pub(crate) use status::hint_items;
pub use status::{
    Bottom, Detail, KEYS_END, Marker, MessageKind, StatusInfo, draw_keys,
    draw_lone_message, draw_message, draw_prompt, draw_status, percent,
    status_segments, text_rows,
};
pub use table::{
    NO_PANS, TablePan, TablePans, draw_table_header,
    draw_table_header_highlights, fade_framed_tables, framed_view,
};
#[cfg(test)]
pub use viewport_widget::draw_content;
pub use viewport_widget::{
    ContentStyle, ImageRows, LeftColumns, LinkLook, LinkSource, count_digits,
    draw_content_with, draw_highlights, gutter_columns, span_cells,
    span_columns, text_after_lead,
};
