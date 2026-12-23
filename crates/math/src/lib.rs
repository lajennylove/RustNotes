//! LaTeX math (`$x^2$`, `$$\frac{a}{b}$$`) to SVG, for the reading view.
//!
//! MiTeX turns the LaTeX into Typst math, which Typst lays out with the
//! bundled Libertinus Math font. Nothing here touches the disk or the
//! network: the fonts and MiTeX's Typst definitions are compiled in.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime};
use typst::layout::{Abs, Frame, FrameItem};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};

/// A typeset formula.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    /// The SVG document.
    pub svg: String,
    /// Size in pixels at the requested font size.
    pub width: f32,
    pub height: f32,
    /// Distance from the top to the text baseline, in pixels, so inline
    /// math lines up with the words around it.
    pub baseline: f32,
}

thread_local! {
    static CATCHING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether this thread is inside one of this crate's panic guards: a panic
/// there becomes an error, so a crash reporter should not report it.
pub fn catching() -> bool {
    CATCHING.with(|c| c.get() > 0)
}

/// Runs `f`, turning a panic into `Err`, with [`catching`] true meanwhile.
fn guard<R>(f: impl FnOnce() -> R) -> std::thread::Result<R> {
    CATCHING.with(|c| c.set(c.get() + 1));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    CATCHING.with(|c| c.set(c.get() - 1));
    result
}

/// Renders `tex` (without the `$` delimiters) as display math (`display`)
/// or inline math, at `size` pixels per em in `color` (`0xRRGGBB`).
pub fn render(tex: &str, display: bool, size: f32, color: u32) -> Result<Rendered, String> {
    let key = (tex.to_string(), display, size.to_bits(), color);
    if let Some(hit) = CACHE.lock().unwrap().get(&key) {
        return hit.clone();
    }
    // MiTeX panics on some malformed input; a formula must never take the
    // app down with it.
    let result = guard(|| typeset(tex, display, size, color))
        .unwrap_or_else(|_| Err("cannot read this formula".to_string()));
    let mut cache = CACHE.lock().unwrap();
    if cache.len() > 2000 {
        cache.clear();
    }
    cache.insert(key, result.clone());
    result
}

type Key = (String, bool, u32, u32);
static CACHE: LazyLock<Mutex<HashMap<Key, Result<Rendered, String>>>> =
    LazyLock::new(Default::default);

fn typeset(tex: &str, display: bool, size: f32, color: u32) -> Result<Rendered, String> {
    let converted = mitex::convert_math(tex, Some(spec()?))?;
    // Points are pixels here: Typst lays out at 72 units per inch and the
    // SVG keeps those units.
    let main = format!(
        "#import \"/latex/standard.typ\": package\n\
         #set page(width: auto, height: auto, margin: 0pt, fill: none)\n\
         #set text(size: {size}pt, fill: rgb(\"#{color:06x}\"), font: \"Libertinus Serif\", top-edge: \"bounds\", bottom-edge: \"bounds\")\n\
         #show math.equation: set text(font: \"Libertinus Math\")\n\
         #math.equation(block: {display}, eval(\"$\" + {src} + \"$\", scope: package.scope).body)\n",
        src = typst_string(&converted),
    );
    let document = compile(main)?;
    let page = document.pages().first().ok_or("nothing to show")?;
    let frame = &page.frame;
    // Display math stands on its own row, so only inline math needs one.
    let baseline = if display {
        frame.height()
    } else {
        baseline(frame).unwrap_or(frame.height())
    };
    Ok(Rendered {
        svg: typst_svg::svg(page, &Default::default()),
        width: frame.width().to_pt() as f32,
        height: frame.height().to_pt() as f32,
        baseline: baseline.to_pt() as f32,
    })
}

fn compile(main: String) -> Result<typst_layout::PagedDocument, String> {
    typst::compile::<typst_layout::PagedDocument>(&Formula::new(main))
        .output
        .map_err(|errors| {
            errors
                .iter()
                .map(|e| e.message.to_string())
                .collect::<Vec<_>>()
                .join("; ")
        })
}

/// MiTeX's command table, read from our copy of its Typst definitions the
/// way MiTeX's own build does (`typst query ... "<mitex-packages>"`). The
/// table MiTeX ships names symbols Typst 0.15 no longer has.
fn spec() -> Result<mitex::CommandSpec, String> {
    static SPEC: LazyLock<Result<mitex::CommandSpec, String>> = LazyLock::new(|| {
        use typst::foundations::{Label, Selector};
        use typst::introspection::{Introspector, MetadataElem};
        let document = compile(
            "#import \"/latex/standard.typ\": package\n\
             #metadata((package,)) <mitex-packages>\n"
                .to_string(),
        )?;
        let label =
            Label::new(typst::utils::PicoStr::intern("mitex-packages")).ok_or("bad label")?;
        let content = document
            .introspector()
            .query_first(&Selector::Label(label))
            .ok_or("no command table")?;
        let value = &content
            .to_packed::<MetadataElem>()
            .ok_or("no command table")?
            .value;
        let json = serde_json::to_value(value).map_err(|e| e.to_string())?;
        let packages: mitex_spec::query::PackagesVec =
            serde_json::from_value(json).map_err(|e| e.to_string())?;
        let mut spec = mitex_spec::JsonCommandSpec::default();
        for package in packages.0 {
            spec.commands.extend(package.spec.commands);
        }
        Ok(spec.into())
    });
    SPEC.clone()
}

/// The equation's baseline, from the top of `frame`: Typst puts the
/// equation's start tag on it (the equation is not always a group of its
/// own, so its frame's baseline cannot be relied on).
fn baseline(frame: &Frame) -> Option<Abs> {
    use typst::introspection::Tag;
    use typst::math::EquationElem;
    frame.items().find_map(|(pos, item)| match item {
        FrameItem::Tag(Tag::Start(content, _)) if content.is::<EquationElem>() => Some(pos.y),
        FrameItem::Group(group) => baseline(&group.frame).map(|b| pos.y + b),
        _ => None,
    })
}

/// `s` as a Typst string literal.
fn typst_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

const PRELUDE: &str = include_str!("../assets/mitex/prelude.typ");
const STANDARD: &str = include_str!("../assets/mitex/standard.typ");
/// The bundled fonts (Libertinus Math and Serif, SIL OFL 1.1), for other
/// crates that typeset with Typst.
pub const FONTS: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/LibertinusMath-Regular.otf"),
    include_bytes!("../assets/fonts/LibertinusSerif-Regular.otf"),
];

struct Shared {
    library: LazyHash<Library>,
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
    prelude: Source,
    standard: Source,
}

static SHARED: LazyLock<Shared> = LazyLock::new(|| {
    let fonts: Vec<Font> = FONTS
        .iter()
        .flat_map(|data| Font::iter(Bytes::new(*data)))
        .collect();
    Shared {
        library: LazyHash::new(Library::default()),
        book: LazyHash::new(FontBook::from_fonts(&fonts)),
        prelude: Source::new(file_id("/prelude.typ"), PRELUDE.to_string()),
        standard: Source::new(file_id("/latex/standard.typ"), STANDARD.to_string()),
        fonts,
    }
});

fn file_id(path: &str) -> FileId {
    RootedPath::new(
        VirtualRoot::Project,
        VirtualPath::new(path).expect("static path"),
    )
    .intern()
}

/// A Typst world holding one formula and the MiTeX definitions.
struct Formula {
    main: Source,
}

impl Formula {
    fn new(text: String) -> Self {
        Self {
            main: Source::new(file_id("/main.typ"), text),
        }
    }
}

impl World for Formula {
    fn library(&self) -> &LazyHash<Library> {
        &SHARED.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &SHARED.book
    }

    fn main(&self) -> FileId {
        self.main.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        let shared = &*SHARED;
        [&self.main, &shared.prelude, &shared.standard]
            .into_iter()
            .find(|s| s.id() == id)
            .cloned()
            .ok_or_else(|| FileError::NotFound(id.vpath().get_without_slash().into()))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        Err(FileError::NotFound(id.vpath().get_without_slash().into()))
    }

    fn font(&self, index: usize) -> Option<Font> {
        SHARED.fonts.get(index).cloned()
    }

    fn today(&self, _offset: Option<typst::foundations::Duration>) -> Option<Datetime> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_become_svg() {
        let r = render(r"\frac{a}{b} + \sqrt{x^2}", true, 16.0, 0x202020).unwrap();
        assert!(
            r.svg.starts_with("<svg"),
            "{}",
            &r.svg[..80.min(r.svg.len())]
        );
        assert!(r.svg.contains("#202020"));
        assert!(r.width > 20.0 && r.height > 16.0, "{r:?}");
        let frac = render(r"\frac{a}{b}", false, 16.0, 0).unwrap();
        // Inline: the fraction bar sits above the baseline, the denominator below.
        assert!(
            frac.baseline > frac.height * 0.5 && frac.baseline < frac.height,
            "{frac:?}"
        );

        let inline = render("x_1", false, 16.0, 0).unwrap();
        assert!(inline.height < r.height, "{inline:?}");
        // Arrows with labels use our stand-in for xarrow.
        render(r"a \xrightarrow{f} b", false, 16.0, 0).unwrap();
        render(
            r"\begin{pmatrix} 1 & 0 \\ 0 & 1 \end{pmatrix}",
            true,
            16.0,
            0,
        )
        .unwrap();
    }

    /// Every command MiTeX knows maps to a symbol or function Typst 0.15
    /// has (the definitions were written for an older Typst). Failures from
    /// the dummy arguments (`\\color{a}`, `\\ref{a}`) are fine.
    #[test]
    fn every_command_names_something_typst_has() {
        let mut stale = Vec::new();
        for (name, item) in spec().unwrap().items() {
            let tex = match item {
                mitex::CommandSpecItem::Env(_) => {
                    format!("\\begin{{{name}}} a & b \\\\ c & d \\end{{{name}}}")
                }
                _ => format!("\\{name}{{a}}{{b}}"),
            };
            if let Err(e) = render(&tex, true, 16.0, 0) {
                let table_only = ["toprule", "midrule", "bottomrule", "textwidth"];
                if e.contains("symbol modifier")
                    || (e.starts_with("unknown variable")
                        && !e.ends_with(": a")
                        && !table_only.contains(&name))
                {
                    stale.push(format!("{tex}: {e}"));
                }
            }
        }
        assert!(stale.is_empty(), "{stale:#?}");
    }

    #[test]
    fn note_text_cannot_run_typst_code() {
        // MiTeX escapes `#`, so these stay symbols in the formula.
        for tex in ["#while true {}", r#"x"); #panic("boom"#, r"\text{#panic()}"] {
            assert!(render(tex, false, 16.0, 0).is_ok(), "{tex}");
        }
    }
}
