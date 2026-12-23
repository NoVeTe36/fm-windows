//! The window: what it shows and how it answers the keyboard and the mouse.
//!
//! Everything slow happens elsewhere: `fm-engine` reads folders, background tasks sort.

#![forbid(unsafe_code)]

#[cfg(feature = "bench")]
pub mod bench;
mod browser;
mod browser_view;
mod text;
mod text_input;
mod theme;
mod type_ahead;

pub use browser::Services;
pub use browser_view::open_window;
