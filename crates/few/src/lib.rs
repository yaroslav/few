//! few—an omnivorous terminal reader and pager. Not less: fewer.

#![warn(missing_docs)]

mod anim;
pub mod app;
mod config_file;
mod editor;
mod effects;
mod keymap;
pub mod lessopen;
mod links;
pub use links::EditorLinks;
mod origin;
mod paint;
pub mod picture_files;
mod run;
pub mod startup;
#[cfg(test)]
mod test_image;
#[cfg(test)]
mod test_packed;
#[cfg(test)]
mod test_styler;
mod ui;
