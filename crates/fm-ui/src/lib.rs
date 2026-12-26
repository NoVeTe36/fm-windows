//! The window: what it shows and how it answers the keyboard and the mouse.
//!
//! Everything slow happens elsewhere: `fm-engine` reads folders, background tasks sort.

#![forbid(unsafe_code)]

#[cfg(feature = "bench")]
pub mod bench;
mod browser;
mod browser_view;
mod command;
mod crumbs;
mod film;
mod icon_cache;
mod jobs;
mod jobs_view;
mod menu;
mod places;
mod preview;
mod preview_view;
mod question_view;
mod search;
mod sidebar;
mod text;
mod text_input;
mod theme;
mod toolbar;
mod type_ahead;
mod workspace;
mod workspace_view;

pub use browser::Services;
pub use workspace_view::open_window;
