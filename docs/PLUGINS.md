# RustNotes plugins

RustNotes runs plugins as WebAssembly modules, through
[wasmi](https://github.com/wasmi-labs/wasmi), an interpreter. Obsidian's
JavaScript plugins do not run. The `plugins` crate is the host, and
`crates/plugins/sample/uppercase` is a complete example written in
WebAssembly text.

## Installing

Use **Settings ▸ Plugins** (☰ ▸ Preferences ▸ Plugins…, or the command
"Plugins: Install and manage plugins"): install from a `.zip` (the plugin's
files at the top or in one folder) or from a folder. RustNotes checks the
plugin first (manifest, code, `rn_init`), shows what it will be allowed to
do, and copies it in only when you confirm; a plugin with the same id is
replaced. The same page switches plugins off and on (`"disabledPlugins"` in
the app's `settings.json`), removes them, and installs the plugins that come
with RustNotes (**Cover image**, `crates/plugins/bundled/cover-image`).

Each plugin is a folder inside the plugins folder in the app's state folder:

| OS | Plugins folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\RustNotes\state\plugins` |
| macOS | `~/Library/Application Support/RustNotes/plugins` |
| Linux | `$XDG_STATE_HOME/rustnotes/plugins` |

Open this folder with **☰ ▸ Preferences ▸ Plugins folder…**, or with the
command "Plugins: Open plugins folder". Plugins are never read from a vault.

A plugin folder holds:

- `manifest.json`:
  ```json
  {
    "id": "uppercase",
    "name": "Uppercase",
    "version": "1.0.0",
    "description": "Upper-cases the selected text.",
    "author": "You",
    "capabilities": ["editor:read", "editor:write"]
  }
  ```
  The `id` may contain only letters, digits, `-` and `_`.
- `plugin.wasm`, a WebAssembly module, or `plugin.wat`, the same module in
  WebAssembly text.

Plugins load when the first vault window opens, and again whenever one is
installed, removed or switched in Settings ▸ Plugins. Their commands appear
in the command palette as "Plugin name: Command name".

## Capabilities

A plugin gets only what its manifest asks for. Calling a host function
without its capability stops the command with an error.

| Capability | Host functions |
| --- | --- |
| `vault:read` | `list_notes`, `read_note`, `note_property`, `resolve_link` |
| `editor:read` | `active_note`, `selection` |
| `editor:write` | `replace_selection` |
| `navigate` | `open_note` |
| `view:header` | `rn_note_header` is called; `show_header_image` |
| none needed | `log`, `set_status`, `register_command` |

Plugins never write files. Their changes come back to the app as actions,
which it applies the usual way: a replaced selection is one editor edit (one
undo step), and opening a note works as following a link does.

## ABI

All strings are UTF-8 and are passed as a pointer and a length into the
plugin's memory.

The plugin exports:

- `memory`
- `rn_alloc(len: i32) -> i32`: returns `len` bytes of the plugin's memory
  that the host may write into. Each call runs in a fresh instance, so a
  bump allocator is enough.
- `rn_init()` (optional): runs once when the plugin loads. This is the only
  place where `register_command` works, and the only host function it may
  call.
- `rn_run(id_ptr: i32, id_len: i32)`: runs the command with that id.
- `rn_note_header()` (optional, needs `view:header`): runs for each note
  shown in the reading view or Live Preview, with that note as the active
  note, and again when its front matter, the vault's files or the plugins
  change. It may call `show_header_image` to put an image above the note.

The host provides these imports, in module `"rustnotes"`:

| Function | Signature |
| --- | --- |
| `register_command(id_ptr, id_len, name_ptr, name_len)` | `(i32, i32, i32, i32)` |
| `log(ptr, len)` | `(i32, i32)`. Writes to the app's standard error. |
| `set_status(ptr, len)` | `(i32, i32)`. Shows text in the status bar. |
| `active_note() -> i64` | Vault path of the active note. |
| `selection() -> i64` | Selected text in the editor. |
| `list_notes() -> i64` | Every note path, separated by `\n`. |
| `read_note(path_ptr, path_len) -> i64` | A note's text. |
| `replace_selection(ptr, len)` | `(i32, i32)` |
| `open_note(path_ptr, path_len)` | `(i32, i32)` |
| `note_property(name_ptr, name_len) -> i64` | A property of the active note (front matter): its value, a list's items one per line, links as written (`[[Cover.png]]`). |
| `resolve_link(ptr, len) -> i64` | The vault file a link in the active note points to (`[[Cover.png]]`, `![[a.png\|300]]`, `[a](img/a.png)`, `img/a.png`), if it exists. |
| `show_header_image(path_ptr, path_len, max_width, max_height)` | `(i32, i32, i32, i32)`. In `rn_note_header` only: shows a vault image above the note, scaled to fit (16 to 4096 pixels). In Live Preview the first such image is drawn over the front matter's closing `---`. |

A function that returns `i64` copies its string into the plugin's memory
through `rn_alloc` and returns `ptr << 32 | len`. It returns `-1` when there
is nothing to return, for example no selection or no such note.

## Limits

- Each call has a budget of 200 million instructions (wasmi fuel). A plugin
  that runs longer is stopped, and the status bar reports it.
- Each instance can use at most 64 MiB of memory.
- Every command runs in a new instance, so nothing persists between calls.
