// The theme generator (themegen) builds a 100-key JSON object with json!.
#![recursion_limit = "512"]
//! UI-agnostic application logic for RustNotes. No GPUI here: the desktop app
//! (`app`) and future mobile shells drive these types.

pub mod appsettings;
pub mod backlinks;
pub mod banner;
pub mod bookmarks;
pub mod canvas;
pub mod commands;
pub mod crash;
pub mod csstheme;
pub mod csv;
pub mod daily;
pub mod document;
pub mod format;
pub mod fuzzy;
pub mod hotkeys;
pub mod links;
pub mod livepreview;
pub mod moment;
pub mod properties;
pub mod reading;
pub mod recovery;
pub mod session;
pub mod settings;
pub mod styling;
pub mod tags;
pub mod templater;
pub mod templates;
pub mod themegen;
pub mod tree;
pub mod unique;
pub mod vaults;
pub mod words;
pub mod workspace;
