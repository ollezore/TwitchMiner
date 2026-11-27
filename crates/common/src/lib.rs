//! Shared pieces for both drop miners: settings, the UI <-> backend protocol,
//! image loading, notifications and small helpers.

pub mod history;
pub mod images;
pub mod model;
pub mod settings;
pub mod util;

pub use model::*;
pub use settings::{PriorityMode, Settings, ThemeMode};
