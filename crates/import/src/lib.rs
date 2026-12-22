//! Importers that turn other apps' exports into vault files.
//!
//! - [`notion`]: Notion's "Markdown & CSV" export (a `.zip`) to notes,
//!   CSV tables and `.base` files. Clean-room: built from the shape of the
//!   export's files, not from any other importer's code.

pub mod notion;
