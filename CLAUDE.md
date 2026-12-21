# RustNotes

A fast, native Rust notes app that opens Obsidian vaults unchanged. MIT licensed.
The full plan and roadmap are in `docs/PLAN.md`.

## Rules that must not break
- **The vault is the source of truth.** Never write caches or app state into a vault. Only `.md`, `.canvas`, `.base`, attachments and `.obsidian/*.json` are touched.
- **Byte-exact saves.** Never reformat what the user didn't edit: keep line endings, frontmatter order and quoting.
- **External writers exist** (obsidian-mcp, git, Obsidian itself). Check the SHA-256 etag before every write (`vault::Vault::write` with `if_match`).
- Leave `.obsidian/`, `.obsidian-mcp/`, `.git/` and `.trash/` alone (`vault::RESERVED_DIRS`).
- Core crates (`vault`, `ofm`, `resolve`, `index`, `live`, `search`, `mcp`, `app_core`) must not depend on GPUI, so mobile stays possible.
- Compatibility comes from public sources: Obsidian Help docs, the JSON Canvas spec, the MIT `obsidian-api` typings, and real vault files. Do not copy code from Obsidian or from Zed's GPL/AGPL crates. Use only MIT, Apache or BSD dependencies.

## Layout
- `crates/vault` — safe file access, etags, atomic writes, note listing.
- `crates/ofm` — Obsidian-Flavored Markdown scanner: frontmatter, wikilinks, embeds, Markdown links, tags, headings, block ids, `%%comments%%` and `==highlights==` (byte ranges).
- `crates/resolve` — link resolution (strict obsidian-mcp rules + best-candidate display rules) and link rewriting on move/delete.
- `crates/index` — in-memory index built in parallel (rayon): backlinks, unresolved links, tags; incremental `update`/`remove`. Warm-start cache of parsed notes in the OS cache folder (`index::cache`, hand-rolled binary format); bump `ofm::VERSION` whenever parser output changes.
- `crates/search` — Obsidian search-query syntax (Help page "Search"): parser + parallel evaluator over note texts (substring/regex, `tag:`, `line:`/`block:`/`section:`/`task:`, `[property:value]`). Highlights are computed per shown hit (`Query::highlights`). Regexes use Rust `regex` syntax (no look-around).
- `crates/live` — live view of a vault: watched file and folder list (`files()`, `folders()` incl. empty ones; notify; full rescans every 30 s on network paths or when the watcher fails) and lazily cached note texts. `Options::background_scan` lists the vault on a thread so `open` returns at once (the app uses it); listing calls wait for that first scan, so nobody sees a partial vault. Reads only; writers must still check the on-disk etag.
- `crates/mcp` — built-in MCP server (stdio JSON-RPC) with obsidian-mcp@2's 12 `obsidian_*` tools. `src/tools.json` is obsidian-mcp's exact schema (MIT, see `NOTICE.md`). The only code that writes to `.obsidian-mcp/`: `trash/`, the `locks/write` lock shared with obsidian-mcp, and the `transactions/` journal (`src/txn.rs`; same manifest format, so either tool can list, recover or undo the other's changes).
- `crates/cli` — `rustnotes index <vault>`, `rustnotes search [--match-case] <vault> <query>`, `rustnotes mcp --vault id=/abs/path [--http host:port]` (rolls back interrupted transactions at startup) and `rustnotes recovery list|restore --vault id=/abs/path [--id <txn>]`.
- `crates/app_core` — UI-agnostic app logic: `document` (open/save through `Vault::write` with `if_match`, conflict and deleted states), `workspace` (panes, tabs, pins, history), `fuzzy` (quick-switcher ranking), `tree` (file-explorer tree: folders first, case-insensitive), `links` (link under the cursor, heading/`^block` lookup), `session` (window layout per vault in the OS state folder: `%LOCALAPPDATA%\RustNotes\state`, `~/Library/Application Support/RustNotes`, `$XDG_STATE_HOME/rustnotes`; `save` refuses paths inside the vault), `commands` (Obsidian command ids and default hotkeys), `hotkeys` (reads `.obsidian/hotkeys.json`, never writes it), `properties` (frontmatter edits that rewrite only the changed property's lines, in the note's line endings; kinds from `.obsidian/types.json`, read only), `reading` (turns Obsidian syntax into plain Markdown for the reading view: properties table, `rn:file/`, `rn:new/`, `rn:tag/` link URLs, note embeds up to depth 3, callouts (top-level ones as `[!kind]` blocks, kinds and aliases in `CALLOUT_KINDS`, nested ones as quotes with a bold title), highlights as `<mark>`; keeps a map back to source offsets so checkbox clicks edit the right bytes).
- `crates/app` — GPUI desktop shell (`rustnotes-app <vault>`): gpui 0.3 + gpui-component 1.0 (Apache-2.0) editor with Markdown highlighting. Keep logic in `app_core`; the app only renders and wires events. Autosaves 2 s after typing stops, saves everything when the window closes or the app quits, and polls open notes for outside changes. Never write `.obsidian/workspace.json`: Obsidian owns it. File actions (move/rename, delete to trash, new folder, folder rename/delete and attachment rename/delete via `move_folder_for_app`/`delete_folder_for_app`/`move_file_for_app`/`delete_file_for_app` in `mcp/src/folders.rs`, which are app-only and not MCP tools) go through an embedded `mcp::Server` (`move_note_for_app` also rebases the moved note's own relative links via `resolve::rebase_links`), so they are journaled and undoable with `rustnotes recovery`; they are off when the folder has no `.obsidian`. The reading view (Ctrl+E, `markdown:toggle-preview`, per tab and saved in the session) is gpui-component's `TextView` over `app_core::reading` output; the hidden editor never keeps focus there. Callouts are coloured block surfaces, and links show a hover preview (the target note or section, rendered the same way). Properties are edited in a panel above the reading view (`shell/props.rs`; "Add file property", Mod+;). Links to a heading or block scroll that block to the top (`OpenDoc::reveal`, applied once the view has laid out); set `scrollable(true)` on the `TextView` element itself, since it overrides the state's flag. Never block the UI thread on vault-wide work: tree rebuilds and searches run on the background executor.
- `crates/devtools` — `gen-vault <dir> [notes]` (deterministic synthetic vault), `bench <vault> [--runs N] [--json FILE]` and `bench-compare`.
- `tests/fixtures/vaults/` — sample vaults used by tests.

## MCP contract
- `crates/mcp/tests/golden/obsidian-mcp-2.0.1.json` records obsidian-mcp's real responses on a copy of `tests/fixtures/vaults/basic`; `tests/contract.rs` replays it and must stay green. If the fixture vault changes, re-record the golden file.
- Deliberate differences: frontmatter keys other than `tags` are kept byte-for-byte; inline tag search reports file line numbers; `./Note` links in capitalised folders resolve; `ambiguous_links` counts only links that could mean the moved/deleted note; filename search does not read note contents (so no unreadable-note warnings in that mode).
- HTTP transport (`mcp::http`, feature `http`, on in the CLI): stateless Streamable HTTP at `/mcp`, JSON responses only. Keep its guards: loopback-only unless `RUSTNOTES_MCP_TOKEN` is set, Host/Origin checks against DNS rebinding, bearer token compared in constant time.
- Every write goes through `txn::run`: snapshot → manifest `committing` → apply → `committed`. Never write vault files around it.
- Search, rename-tag and link planning read from the `live` cache; single-note tools read from disk. Every write goes through `commit` (txn + cache refresh).

## Commands
- `cargo gc test --workspace` (cargo-gc wraps cargo and prunes stale build artifacts)
- `cargo gc clippy --workspace --all-targets -- -D warnings`
- `cargo run -p rustnotes-cli -- index <path-to-vault>`
- `cargo run -p rustnotes-cli -- mcp --vault notes=<absolute-path-to-vault>`
- Benchmarks: `cargo build --release -p devtools`, then `target/release/gen-vault <scratch-dir> 50000` and `target/release/bench <scratch-dir>`. Never point either at a real vault.
- Regression check: `scripts/bench-compare.sh <base-ref> [notes]` builds the base in a temporary worktree, runs both alternately on a generated vault and fails on > 10% (and > 1 ms) slowdowns. CI runs it on every pull request.
