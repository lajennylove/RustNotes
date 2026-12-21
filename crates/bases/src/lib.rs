//! Obsidian Bases: `.base` files (and ```` ```base ```` blocks) read as
//! views over the vault's files. Built from Obsidian Help's "Bases",
//! "Bases syntax", "Functions" and "Views" pages.
//!
//! - [`base`]: the YAML file (filters, formulas, properties, summaries, views).
//! - [`expr`]: the expression language (lexer and parser).
//! - [`eval`]: evaluating expressions for a file (`file.*`, `note.*`,
//!   `formula.*`, `this`, every documented function).
//! - [`data`]: the files a base looks at.
//! - [`query`]: running a view: filter, columns, sort, limit, group, summaries.
//!
//! Read only: RustNotes never rewrites a `.base` file from this model.

pub mod base;
pub mod data;
pub mod eval;
pub mod expr;
pub mod query;
pub mod value;

pub use base::{Base, Filter, NEW_BASE, Sort, View, parse};
pub use data::{Data, FileData, FileInput};
pub use query::{Cell, Column, Group, Output, Row, run};
pub use value::Value;

/// The current local time, for `now()` and `today()`.
pub fn now() -> jiff::civil::DateTime {
    jiff::Zoned::now().datetime()
}

#[cfg(test)]
mod tests;
