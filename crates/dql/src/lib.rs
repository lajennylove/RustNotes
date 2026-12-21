//! The Dataview Query Language (DQL), from Dataview's public docs
//! (blacksmithgu.github.io/obsidian-dataview: "Structure of a Query",
//! "Query Types", "Data Commands", "Sources", "Expressions", "Literals",
//! "Functions", "Adding Metadata", "Types of Metadata", "Metadata on
//! Pages", "Metadata on Tasks and Lists", "DQL, JS and Inlines").
//!
//! - [`parse`]: queries and expressions.
//! - [`pages`]: fields, list items and tasks read from notes.
//! - [`eval`]: expressions and functions.
//! - [`run`]: `FROM` and the data commands.
//! - [`render`]: results as Markdown.
//! - [`luxon`]: Luxon date and duration formats.
//!
//! Read only: checking a task in a result does not write the note.

pub mod eval;
pub mod luxon;
pub mod pages;
pub mod parse;
pub mod render;
pub mod run;
pub mod tasks;
pub mod value;

pub use eval::Ctx;
pub use pages::Pages;
pub use value::Value;

/// A ```` ```dataview ```` block as Markdown (an error as a line of
/// emphasis).
pub fn query_markdown(src: &str, cx: &Ctx) -> String {
    let q = match parse::query(src) {
        Ok(q) => q,
        Err(e) => return format!("*Dataview: {}*", app_core::reading::escape(&e)),
    };
    match run::run(&q, cx) {
        Ok(ran) => render::markdown(&ran, cx),
        Err(e) => format!("*Dataview: {}*", app_core::reading::escape(&e)),
    }
}

/// An inline query (`` `= this.file.name` ``) as inline Markdown.
pub fn inline_markdown(src: &str, cx: &Ctx) -> String {
    let e = match parse::expr(src) {
        Ok(e) => e,
        Err(e) => return format!("*Dataview: {}*", app_core::reading::escape(&e)),
    };
    let row = cx.this.map_or(Value::Null, Value::Page);
    match cx.eval(&e, &row) {
        Ok(v) => render::value_md(cx, &v),
        Err(e) => format!("*Dataview: {}*", app_core::reading::escape(&e)),
    }
}

/// Whether a query reads file times (worth a stat per file).
pub fn needs_times(src: &str) -> bool {
    ["ctime", "mtime", "cday", "mday"]
        .iter()
        .any(|w| src.contains(w))
}

#[cfg(test)]
mod tests;
