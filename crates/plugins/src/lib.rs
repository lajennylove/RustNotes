//! RustNotes plugins: WebAssembly modules run by wasmi (an interpreter, so
//! it also works where JIT compilers are not allowed, such as iOS). The ABI
//! is documented in `docs/PLUGINS.md`.
//!
//! A plugin is a folder holding `manifest.json` and `plugin.wasm` (or
//! `plugin.wat`, WebAssembly text). It sees only what its manifest's
//! capabilities allow, through host functions; it never touches files.
//! Its effects come back as [`Action`]s that the app applies the normal
//! way (an editor edit is one undo step, notes open as usual). Every call
//! runs in a fresh instance with a fuel (instruction) budget and a memory
//! cap, so a plugin that loops or grows without end is stopped.
//!
//! [`install`]: plugins come as a folder or a `.zip` ([`Package`]), are
//! checked (manifest, code, `rn_init`) before anything is copied, and are
//! copied into the plugins folder as `<id>/`.

mod install;
pub use install::{Installed, MAX_SIZE, Package, bundled, installed, remove};

use serde::Deserialize;
use std::path::{Path, PathBuf};
use wasmi::{
    Caller, Config, Engine, Extern, Linker, Module, Store, StoreLimits, StoreLimitsBuilder,
};

/// Instructions one call may run.
pub const FUEL: u64 = 200_000_000;
/// Memory one instance may use.
pub const MEMORY: usize = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// `list_notes`, `read_note`.
    VaultRead,
    /// `active_note`, `selection`.
    EditorRead,
    /// `replace_selection`.
    EditorWrite,
    /// `open_note`.
    Navigate,
    /// `rn_note_header` is called for every note shown, and may call
    /// `show_header_image`.
    ViewHeader,
}

impl Capability {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "vault:read" => Self::VaultRead,
            "editor:read" => Self::EditorRead,
            "editor:write" => Self::EditorWrite,
            "navigate" => Self::Navigate,
            "view:header" => Self::ViewHeader,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::VaultRead => "vault:read",
            Self::EditorRead => "editor:read",
            Self::EditorWrite => "editor:write",
            Self::Navigate => "navigate",
            Self::ViewHeader => "view:header",
        }
    }

    /// What it allows, for the plugin manager and the install prompt.
    pub fn describe(self) -> &'static str {
        match self {
            Self::VaultRead => "Read your notes and their properties",
            Self::EditorRead => "See the open note and the selected text",
            Self::EditorWrite => "Change the selected text",
            Self::Navigate => "Open notes",
            Self::ViewHeader => "Show images above notes",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RawManifest {
    id: String,
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub capabilities: Vec<Capability>,
}

impl Manifest {
    pub fn parse(json: &str) -> Result<Self, String> {
        let raw: RawManifest =
            serde_json::from_str(json).map_err(|e| format!("manifest.json: {e}"))?;
        let ok_id = !raw.id.is_empty()
            && raw
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !ok_id {
            return Err(format!(
                "manifest.json: id {:?} must be letters, digits, - or _",
                raw.id
            ));
        }
        let capabilities = raw
            .capabilities
            .iter()
            .map(|c| Capability::parse(c).ok_or_else(|| format!("unknown capability {c:?}")))
            .collect::<Result<_, _>>()?;
        Ok(Manifest {
            id: raw.id,
            name: raw.name,
            version: raw.version,
            description: raw.description,
            author: raw.author,
            capabilities,
        })
    }
}

/// A command a plugin registered in `rn_init`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    pub name: String,
}

/// Reads a note's text by vault path.
pub type NoteReader = Box<dyn Fn(&str) -> Option<String>>;
/// Answers one question about the note: a property's value by name, or
/// the vault file a link points to.
pub type Lookup = Box<dyn Fn(&str) -> Option<String>>;

/// What the app gives a command run. Only what the plugin's capabilities
/// allow is passed on to it.
pub struct Inputs {
    pub active_note: Option<String>,
    pub selection: Option<String>,
    pub note_paths: Vec<String>,
    /// Reads a note's text by vault path.
    pub read_note: NoteReader,
    /// A property of the active note (front matter) as text: a list's
    /// items one per line; links as written (`[[Cover.png]]`).
    pub property: Lookup,
    /// The vault file a link in the active note points to (`[[Cover.png]]`,
    /// `![[a.png|300]]`, `img/a.png`), if it exists.
    pub resolve_link: Lookup,
}

impl Default for Inputs {
    fn default() -> Self {
        Inputs {
            active_note: None,
            selection: None,
            note_paths: Vec::new(),
            read_note: Box::new(|_| None),
            property: Box::new(|_| None),
            resolve_link: Box::new(|_| None),
        }
    }
}

/// What a command asks the app to do, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    ReplaceSelection(String),
    OpenNote(String),
    Status(String),
    /// An image above the note (from `rn_note_header`): a vault path, drawn
    /// at most this wide and high, keeping its proportions.
    HeaderImage {
        path: String,
        max_width: u32,
        max_height: u32,
    },
}

#[derive(Debug, Clone)]
pub struct Plugin {
    pub manifest: Manifest,
    pub commands: Vec<Command>,
    pub dir: Option<PathBuf>,
    /// Exports `rn_note_header` and has the `view:header` capability.
    pub header: bool,
    module: Module,
}

struct State {
    capabilities: Vec<Capability>,
    inputs: Inputs,
    actions: Vec<Action>,
    commands: Vec<Command>,
    logs: Vec<String>,
    initialising: bool,
    /// In `rn_note_header`: only header calls make sense.
    header: bool,
    limits: StoreLimits,
}

/// What [`Host::call`] runs.
#[derive(Clone, Copy)]
enum Entry<'a> {
    Init,
    Run(&'a str),
    Header,
}

/// Plugins loaded from a folder, and the engine that runs them.
pub struct Host {
    engine: Engine,
    pub plugins: Vec<Plugin>,
    /// Plugins that could not be loaded: (folder, reason).
    pub errors: Vec<(String, String)>,
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

fn read_bytes(caller: &Caller<'_, State>, ptr: i32, len: i32) -> Result<Vec<u8>, wasmi::Error> {
    let memory = caller
        .get_export("memory")
        .and_then(Extern::into_memory)
        .ok_or_else(|| wasmi::Error::new("the plugin exports no memory"))?;
    let data = memory.data(caller);
    let (start, len) = (ptr as u32 as usize, len as u32 as usize);
    data.get(start..start.saturating_add(len))
        .map(<[u8]>::to_vec)
        .ok_or_else(|| wasmi::Error::new("string out of the plugin's memory"))
}

fn read_string(caller: &Caller<'_, State>, ptr: i32, len: i32) -> Result<String, wasmi::Error> {
    Ok(String::from_utf8_lossy(&read_bytes(caller, ptr, len)?).into_owned())
}

/// Copies `s` into the plugin's memory (through its `rn_alloc`) and returns
/// `ptr << 32 | len`.
fn give(caller: &mut Caller<'_, State>, s: &str) -> Result<i64, wasmi::Error> {
    let alloc = caller
        .get_export("rn_alloc")
        .and_then(Extern::into_func)
        .ok_or_else(|| wasmi::Error::new("the plugin exports no rn_alloc"))?
        .typed::<i32, i32>(&*caller)?;
    let len = i32::try_from(s.len()).map_err(|_| wasmi::Error::new("string too long"))?;
    let ptr = alloc.call(&mut *caller, len)?;
    let memory = caller
        .get_export("memory")
        .and_then(Extern::into_memory)
        .ok_or_else(|| wasmi::Error::new("the plugin exports no memory"))?;
    memory
        .write(&mut *caller, ptr as u32 as usize, s.as_bytes())
        .map_err(|_| wasmi::Error::new("rn_alloc returned memory out of bounds"))?;
    Ok(((ptr as u32 as i64) << 32) | len as i64)
}

fn need(caller: &Caller<'_, State>, cap: Capability) -> Result<(), wasmi::Error> {
    if caller.data().capabilities.contains(&cap) {
        Ok(())
    } else {
        Err(wasmi::Error::new(format!(
            "this needs the {} capability in manifest.json",
            cap.name()
        )))
    }
}

fn not_while_initialising(caller: &Caller<'_, State>) -> Result<(), wasmi::Error> {
    if caller.data().initialising {
        Err(wasmi::Error::new("not available in rn_init"))
    } else {
        Ok(())
    }
}

impl Host {
    pub fn new() -> Self {
        let mut config = Config::default();
        config.consume_fuel(true);
        Host {
            engine: Engine::new(&config),
            plugins: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Loads every plugin folder in `dir` (missing folder: none).
    pub fn load_dir(dir: &Path) -> Self {
        Self::load_dir_except(dir, &[])
    }

    /// Loads the plugin folders in `dir` except those whose manifest id is
    /// in `disabled`.
    pub fn load_dir_except(dir: &Path, disabled: &[String]) -> Self {
        let mut host = Host::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return host;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for d in dirs {
            let name = d
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let manifest = match std::fs::read_to_string(d.join("manifest.json")) {
                Ok(m) => m,
                Err(_) => continue, // not a plugin folder
            };
            if Manifest::parse(&manifest).is_ok_and(|m| disabled.contains(&m.id)) {
                continue;
            }
            let code = std::fs::read(d.join("plugin.wasm"))
                .or_else(|_| std::fs::read(d.join("plugin.wat")));
            let result = match code {
                Ok(code) => host.add(&manifest, &code),
                Err(_) => Err("no plugin.wasm or plugin.wat".to_string()),
            };
            match result {
                Ok(()) => {
                    if let Some(p) = host.plugins.last_mut() {
                        p.dir = Some(d.clone());
                    }
                }
                Err(e) => host.errors.push((name, e)),
            }
        }
        host
    }

    /// Adds a plugin from its manifest and code (`.wasm` bytes or WAT
    /// text), running its `rn_init` to collect its commands.
    pub fn add(&mut self, manifest: &str, code: &[u8]) -> Result<(), String> {
        let manifest = Manifest::parse(manifest)?;
        if self.plugins.iter().any(|p| p.manifest.id == manifest.id) {
            return Err(format!("another plugin already has id {}", manifest.id));
        }
        let module = Module::new(&self.engine, code).map_err(|e| e.to_string())?;
        let header = manifest.capabilities.contains(&Capability::ViewHeader)
            && module
                .exports()
                .any(|e| e.name() == "rn_note_header" && e.ty().func().is_some());
        let mut plugin = Plugin {
            manifest,
            commands: Vec::new(),
            dir: None,
            header,
            module,
        };
        let state = self.call(&plugin, Entry::Init, Inputs::default())?;
        plugin.commands = state.commands;
        self.plugins.push(plugin);
        Ok(())
    }

    pub fn plugin(&self, id: &str) -> Option<&Plugin> {
        self.plugins.iter().find(|p| p.manifest.id == id)
    }

    /// Runs command `command` of plugin `plugin`. Returns its actions and
    /// log lines.
    pub fn run(
        &self,
        plugin: &str,
        command: &str,
        inputs: Inputs,
    ) -> Result<(Vec<Action>, Vec<String>), String> {
        let p = self
            .plugin(plugin)
            .ok_or_else(|| format!("no plugin {plugin}"))?;
        if !p.commands.iter().any(|c| c.id == command) {
            return Err(format!("{} has no command {command}", p.manifest.name));
        }
        let state = self.call(p, Entry::Run(command), inputs)?;
        Ok((state.actions, state.logs))
    }

    /// Runs every plugin's `rn_note_header` for the note `inputs` describes
    /// (made once per plugin by `inputs`). Returns the images to show
    /// above it, in plugin order, and the errors of plugins that failed.
    pub fn note_header(&self, inputs: &dyn Fn() -> Inputs) -> (Vec<Action>, Vec<String>) {
        let mut actions = Vec::new();
        let mut errors = Vec::new();
        for p in self.plugins.iter().filter(|p| p.header) {
            match self.call(p, Entry::Header, inputs()) {
                Ok(state) => actions.extend(
                    state
                        .actions
                        .into_iter()
                        .filter(|a| matches!(a, Action::HeaderImage { .. })),
                ),
                Err(e) => errors.push(e),
            }
        }
        (actions, errors)
    }

    /// Instantiates the plugin and calls `rn_init`, `rn_run` or
    /// `rn_note_header`.
    fn call(&self, p: &Plugin, entry: Entry<'_>, inputs: Inputs) -> Result<State, String> {
        let name = &p.manifest.name;
        let state = State {
            capabilities: p.manifest.capabilities.clone(),
            inputs,
            actions: Vec::new(),
            commands: Vec::new(),
            logs: Vec::new(),
            initialising: matches!(entry, Entry::Init),
            header: matches!(entry, Entry::Header),
            limits: StoreLimitsBuilder::new()
                .memory_size(MEMORY)
                .instances(1)
                .build(),
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        store.set_fuel(FUEL).map_err(|e| e.to_string())?;
        let linker = self.linker().map_err(|e| e.to_string())?;
        let instance = linker
            .instantiate_and_start(&mut store, &p.module)
            .map_err(|e| format!("{name}: {e}"))?;
        let result = match entry {
            Entry::Init => match instance.get_typed_func::<(), ()>(&store, "rn_init") {
                Ok(init) => init.call(&mut store, ()),
                Err(_) => Ok(()), // rn_init is optional
            },
            Entry::Header => instance
                .get_typed_func::<(), ()>(&store, "rn_note_header")
                .map_err(|_| format!("{name}: rn_note_header takes and returns nothing"))?
                .call(&mut store, ()),
            Entry::Run(cmd) => {
                let run = instance
                    .get_typed_func::<(i32, i32), ()>(&store, "rn_run")
                    .map_err(|_| format!("{name} exports no rn_run"))?;
                let alloc = instance
                    .get_typed_func::<i32, i32>(&store, "rn_alloc")
                    .map_err(|_| format!("{name} exports no rn_alloc"))?;
                let memory = instance
                    .get_memory(&store, "memory")
                    .ok_or_else(|| format!("{name} exports no memory"))?;
                let len = cmd.len() as i32;
                alloc.call(&mut store, len).and_then(|ptr| {
                    memory
                        .write(&mut store, ptr as u32 as usize, cmd.as_bytes())
                        .map_err(|_| wasmi::Error::new("rn_alloc returned memory out of bounds"))?;
                    run.call(&mut store, (ptr, len))
                })
            }
        };
        if let Err(e) = result {
            let out_of_fuel = store.get_fuel().is_ok_and(|f| f == 0);
            return Err(if out_of_fuel {
                format!("{name} ran too long and was stopped")
            } else {
                format!("{name}: {e}")
            });
        }
        Ok(store.into_data())
    }

    fn linker(&self) -> Result<Linker<State>, wasmi::Error> {
        let mut l = Linker::<State>::new(&self.engine);
        const M: &str = "rustnotes";
        l.func_wrap(M, "log", |c: Caller<'_, State>, p: i32, n: i32| {
            let s = read_string(&c, p, n)?;
            let mut c = c;
            c.data_mut().logs.push(s);
            Ok::<(), wasmi::Error>(())
        })?;
        l.func_wrap(
            M,
            "register_command",
            |mut c: Caller<'_, State>, ip: i32, il: i32, np: i32, nl: i32| {
                if !c.data().initialising {
                    return Err(wasmi::Error::new("commands are registered in rn_init"));
                }
                let id = read_string(&c, ip, il)?;
                let name = read_string(&c, np, nl)?;
                let commands = &mut c.data_mut().commands;
                if !commands.iter().any(|x| x.id == id) {
                    commands.push(Command { id, name });
                }
                Ok(())
            },
        )?;
        l.func_wrap(M, "active_note", |mut c: Caller<'_, State>| {
            not_while_initialising(&c)?;
            need(&c, Capability::EditorRead)?;
            match c.data().inputs.active_note.clone() {
                Some(s) => give(&mut c, &s),
                None => Ok(-1),
            }
        })?;
        l.func_wrap(M, "selection", |mut c: Caller<'_, State>| {
            not_while_initialising(&c)?;
            need(&c, Capability::EditorRead)?;
            match c.data().inputs.selection.clone() {
                Some(s) => give(&mut c, &s),
                None => Ok(-1),
            }
        })?;
        l.func_wrap(M, "list_notes", |mut c: Caller<'_, State>| {
            not_while_initialising(&c)?;
            need(&c, Capability::VaultRead)?;
            let all = c.data().inputs.note_paths.join("\n");
            give(&mut c, &all)
        })?;
        l.func_wrap(
            M,
            "read_note",
            |mut c: Caller<'_, State>, p: i32, n: i32| {
                not_while_initialising(&c)?;
                need(&c, Capability::VaultRead)?;
                let path = read_string(&c, p, n)?;
                match (c.data().inputs.read_note)(&path) {
                    Some(text) => give(&mut c, &text),
                    None => Ok(-1),
                }
            },
        )?;
        l.func_wrap(
            M,
            "replace_selection",
            |mut c: Caller<'_, State>, p: i32, n: i32| {
                not_while_initialising(&c)?;
                need(&c, Capability::EditorWrite)?;
                let s = read_string(&c, p, n)?;
                c.data_mut().actions.push(Action::ReplaceSelection(s));
                Ok(())
            },
        )?;
        l.func_wrap(
            M,
            "open_note",
            |mut c: Caller<'_, State>, p: i32, n: i32| {
                not_while_initialising(&c)?;
                need(&c, Capability::Navigate)?;
                let s = read_string(&c, p, n)?;
                c.data_mut().actions.push(Action::OpenNote(s));
                Ok(())
            },
        )?;
        l.func_wrap(
            M,
            "note_property",
            |mut c: Caller<'_, State>, p: i32, n: i32| {
                not_while_initialising(&c)?;
                need(&c, Capability::VaultRead)?;
                let name = read_string(&c, p, n)?;
                match (c.data().inputs.property)(&name) {
                    Some(v) => give(&mut c, &v),
                    None => Ok(-1),
                }
            },
        )?;
        l.func_wrap(
            M,
            "resolve_link",
            |mut c: Caller<'_, State>, p: i32, n: i32| {
                not_while_initialising(&c)?;
                need(&c, Capability::VaultRead)?;
                let link = read_string(&c, p, n)?;
                match (c.data().inputs.resolve_link)(&link) {
                    Some(v) => give(&mut c, &v),
                    None => Ok(-1),
                }
            },
        )?;
        l.func_wrap(
            M,
            "show_header_image",
            |mut c: Caller<'_, State>, p: i32, n: i32, w: i32, h: i32| {
                need(&c, Capability::ViewHeader)?;
                if !c.data().header {
                    return Err(wasmi::Error::new(
                        "show_header_image works in rn_note_header only",
                    ));
                }
                let path = read_string(&c, p, n)?;
                let size = |v: i32| v.clamp(16, 4096) as u32;
                c.data_mut().actions.push(Action::HeaderImage {
                    path,
                    max_width: size(w),
                    max_height: size(h),
                });
                Ok(())
            },
        )?;
        l.func_wrap(
            M,
            "set_status",
            |mut c: Caller<'_, State>, p: i32, n: i32| {
                not_while_initialising(&c)?;
                let s = read_string(&c, p, n)?;
                c.data_mut().actions.push(Action::Status(s));
                Ok(())
            },
        )?;
        Ok(l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPPER: &str = include_str!("../sample/uppercase/plugin.wat");
    const UPPER_MANIFEST: &str = include_str!("../sample/uppercase/manifest.json");

    fn inputs(sel: Option<&str>) -> Inputs {
        Inputs {
            active_note: Some("Notes/A.md".into()),
            selection: sel.map(str::to_string),
            note_paths: vec!["Notes/A.md".into(), "B.md".into()],
            read_note: Box::new(|p| (p == "B.md").then(|| "bee".to_string())),
            ..Inputs::default()
        }
    }

    const COVER: &str = include_str!("../bundled/cover-image/plugin.wat");
    const COVER_MANIFEST: &str = include_str!("../bundled/cover-image/manifest.json");

    fn note(cover: Option<&'static str>) -> Inputs {
        Inputs {
            active_note: Some("Notes/A.md".into()),
            property: Box::new(move |name| (name == "cover").then_some(cover?.to_string())),
            resolve_link: Box::new(|link| {
                (link == "[[An Image.jpeg]]").then(|| "img/An Image.jpeg".to_string())
            }),
            ..Inputs::default()
        }
    }

    #[test]
    fn cover_image_plugin() {
        let mut host = Host::new();
        host.add(COVER_MANIFEST, COVER.as_bytes()).unwrap();
        assert!(host.plugins[0].header);
        assert!(host.plugins[0].commands.is_empty());
        let (actions, errors) = host.note_header(&|| note(Some("[[An Image.jpeg]]")));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            actions,
            [Action::HeaderImage {
                path: "img/An Image.jpeg".into(),
                max_width: 256,
                max_height: 256
            }]
        );
        // No property, or a link to nothing: no image.
        assert!(host.note_header(&|| note(None)).0.is_empty());
        assert!(
            host.note_header(&|| note(Some("[[Missing.png]]")))
                .0
                .is_empty()
        );
        // A long property value: the plugin's memory grows to hold it.
        let long: &'static str = Box::leak("x".repeat(200_000).into_boxed_str());
        let (actions, errors) = host.note_header(&|| note(Some(long)));
        assert!(actions.is_empty() && errors.is_empty(), "{errors:?}");
        // Without view:header, rn_note_header is never called.
        let mut host = Host::new();
        let manifest = COVER_MANIFEST.replace(", \"view:header\"", "");
        assert_ne!(manifest, COVER_MANIFEST);
        host.add(&manifest, COVER.as_bytes()).unwrap();
        assert!(!host.plugins[0].header);
        assert!(
            host.note_header(&|| note(Some("[[An Image.jpeg]]")))
                .0
                .is_empty()
        );
    }

    #[test]
    fn runs_a_command_with_its_capabilities() {
        let mut host = Host::new();
        host.add(UPPER_MANIFEST, UPPER.as_bytes()).unwrap();
        let p = host.plugin("uppercase").unwrap();
        assert_eq!(
            p.commands,
            [Command {
                id: "upper".into(),
                name: "Uppercase selection".into()
            }]
        );
        let (actions, _) = host
            .run("uppercase", "upper", inputs(Some("héllo, wörld")))
            .unwrap();
        assert_eq!(actions, [Action::ReplaceSelection("HéLLO, WöRLD".into())]);
        let (actions, _) = host.run("uppercase", "upper", inputs(None)).unwrap();
        assert_eq!(actions, [Action::Status("Nothing selected".into())]);
        assert!(host.run("uppercase", "nope", inputs(None)).is_err());
        // Without editor:write the same code is refused.
        let mut host = Host::new();
        let manifest = UPPER_MANIFEST.replace(", \"editor:write\"", "");
        host.add(&manifest, UPPER.as_bytes()).unwrap();
        let e = host
            .run("uppercase", "upper", inputs(Some("x")))
            .unwrap_err();
        assert!(e.contains("editor:write"), "{e}");
    }

    const READER: &str = r#"(module
      (import "rustnotes" "register_command" (func $reg (param i32 i32 i32 i32)))
      (import "rustnotes" "read_note" (func $read (param i32 i32) (result i64)))
      (import "rustnotes" "list_notes" (func $list (result i64)))
      (import "rustnotes" "set_status" (func $status (param i32 i32)))
      (import "rustnotes" "open_note" (func $open (param i32 i32)))
      (import "rustnotes" "log" (func $log (param i32 i32)))
      (memory (export "memory") 1)
      (global $heap (mut i32) (i32.const 1024))
      (data (i32.const 0) "read")
      (data (i32.const 8) "loop")
      (data (i32.const 16) "B.md")
      (func (export "rn_alloc") (param $n i32) (result i32)
        (local $p i32) (local.set $p (global.get $heap))
        (global.set $heap (i32.add (global.get $heap) (local.get $n))) (local.get $p))
      (func (export "rn_init")
        (call $reg (i32.const 0) (i32.const 4) (i32.const 0) (i32.const 4))
        (call $reg (i32.const 8) (i32.const 4) (i32.const 8) (i32.const 4)))
      (func (export "rn_run") (param $p i32) (param $n i32)
        (local $r i64)
        ;; "loop" never returns.
        (if (i32.eq (i32.load8_u (local.get $p)) (i32.const 108))
          (then (loop $l (br $l))))
        (local.set $r (call $read (i32.const 16) (i32.const 4)))
        (call $status (i32.wrap_i64 (i64.shr_u (local.get $r) (i64.const 32))) (i32.wrap_i64 (local.get $r)))
        (local.set $r (call $list))
        (call $log (i32.wrap_i64 (i64.shr_u (local.get $r) (i64.const 32))) (i32.wrap_i64 (local.get $r)))
        (call $open (i32.const 16) (i32.const 4))))"#;

    #[test]
    fn reads_the_vault_and_stops_runaway_plugins() {
        let manifest =
            r#"{"id":"reader","name":"Reader","capabilities":["vault:read","navigate"]}"#;
        let mut host = Host::new();
        host.add(manifest, READER.as_bytes()).unwrap();
        let (actions, logs) = host.run("reader", "read", inputs(None)).unwrap();
        assert_eq!(
            actions,
            [
                Action::Status("bee".into()),
                Action::OpenNote("B.md".into())
            ]
        );
        assert_eq!(logs, ["Notes/A.md\nB.md"]);
        let e = host.run("reader", "loop", inputs(None)).unwrap_err();
        assert!(e.contains("ran too long"), "{e}");
        // Same id twice, bad manifests, bad code.
        assert!(host.add(manifest, READER.as_bytes()).is_err());
        assert!(Manifest::parse(r#"{"id":"a/b","name":"x"}"#).is_err());
        assert!(Manifest::parse(r#"{"id":"a","name":"x","capabilities":["fs"]}"#).is_err());
        assert!(
            Host::new()
                .add(r#"{"id":"z","name":"z"}"#, b"not wasm")
                .is_err()
        );
    }

    #[test]
    fn loads_plugin_folders() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("uppercase");
        std::fs::create_dir(&p).unwrap();
        std::fs::write(p.join("manifest.json"), UPPER_MANIFEST).unwrap();
        std::fs::write(p.join("plugin.wat"), UPPER).unwrap();
        let broken = dir.path().join("broken");
        std::fs::create_dir(&broken).unwrap();
        std::fs::write(broken.join("manifest.json"), "{}").unwrap();
        std::fs::create_dir(dir.path().join("not-a-plugin")).unwrap();
        let host = Host::load_dir(dir.path());
        assert_eq!(host.plugins.len(), 1);
        assert_eq!(host.plugins[0].dir.as_deref(), Some(p.as_path()));
        assert_eq!(host.errors.len(), 1);
        assert_eq!(host.errors[0].0, "broken");
        assert!(
            Host::load_dir(&dir.path().join("missing"))
                .plugins
                .is_empty()
        );
    }
}
