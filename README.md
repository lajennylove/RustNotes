<p align="center">
  <img src="crates/app/assets/icons/rustnotes.png" width="96" alt="RustNotes logo">
</p>

<h1 align="center">RustNotes</h1>

<p align="center">
  A fast, native notes app in Rust that opens Obsidian vaults unchanged<br>
  and imports Notion workspaces.<br>
  <a href="https://lajennylove.github.io/RustNotes/">Product page</a> ·
  <a href="https://github.com/lajennylove/RustNotes/releases">Downloads</a>
</p>

<p align="center">
  <img src="site/images/live-preview.jpg" alt="RustNotes editing a note in Live Preview, with the file tree and outline">
</p>
<p align="center">
  <img src="site/images/reading-view.jpg" width="49%" alt="The reading view">
  <img src="site/images/graph.jpg" width="49%" alt="The graph view">
</p>

This README is for people who want to build or work on RustNotes. For what
the app does, with screenshots, see the [product page](https://lajennylove.github.io/RustNotes/).

## Download

Installers for every platform are on the
[latest release](https://github.com/lajennylove/RustNotes/releases/latest); after that the app updates itself.

| System | File |
|---|---|
| Windows 10/11 (64-bit) | `RustNotes-<version>-x64.msi` |
| macOS (Apple silicon and Intel) | `RustNotes-<version>-universal.dmg`: drag RustNotes to Applications. It is not notarized yet: if macOS blocks the first launch, choose Open Anyway in System Settings ▸ Privacy & Security. |
| Linux (x86_64) | `RustNotes-<version>-x86_64.AppImage`, or `rustnotes_<version>_amd64.deb` for Debian and Ubuntu (includes the `rustnotes` command-line tool and MCP server) |

The release's `latest.json` lists a SHA-256 for each file.

## Set up with your AI agent

Paste one of these into Claude Code, OpenCode, Codex, Cursor or any other
agent:

- **Install the app and connect its MCP server to your agent:**
  ```
  Read https://lajennylove.github.io/RustNotes/llms.txt and set me up with RustNotes.
  ```
- **Set up this repository for development:**
  ```
  Read https://lajennylove.github.io/RustNotes/llms-dev.txt and set me up to work on RustNotes.
  ```

The agent follows [`site/llms.txt`](site/llms.txt) or
[`site/llms-dev.txt`](site/llms-dev.txt) and asks before installing anything
or editing your config files.

## Benchmarks

Opening a real 233-note iCloud vault on a MacBook Pro (Apple M3 Pro),
against Obsidian 1.14.5 with three community plugins (Dataview, Banners,
Icon Folder). Median of 5 warm starts for each app, run alternately.
"Fully loaded" is when the app's CPU use stays under 3% of one core for 2
seconds.

| | Obsidian | RustNotes |
|---|---|---|
| Window on screen | 0.59 s | **0.44 s** |
| Fully loaded | 1.89 s | **0.45 s** (4× faster) |
| Memory after loading | 651 MB (4 processes) | **119 MB** (1 process) |
| CPU time to open | 1.9 s | **0.3 s** |

For large synthetic vaults (50,000 notes) and regression checks, see
`bench` and `scripts/bench-compare.sh` under [Checks](#checks).

## Ground rules

These keep RustNotes safe to use on a vault that Obsidian, git, sync tools or
an MCP client also edit. Pull requests that break them cannot be merged.

- **The vault is the source of truth.** Only `.md`, `.canvas`, `.base`,
  attachments and `.obsidian/*.json` are ever touched. Caches and app state
  live in the OS state folder, never in the vault.
- **Byte-exact saves.** Never reformat what the user didn't edit: line
  endings, frontmatter order and quoting stay as they were.
- **Other writers exist.** Every write checks the file's SHA-256 etag first
  (`vault::Vault::write` with `if_match`).
- **Core crates stay UI-free.** Only `crates/app` depends on GPUI, so the
  core can later serve mobile apps.
- **Clean-room compatibility.** Behaviour comes from public sources: the
  Obsidian Help pages, the JSON Canvas spec, the MIT `obsidian-api` typings
  and real vault files. Never copy code from Obsidian, or from Zed's GPL/AGPL
  crates.
- **Permissive dependencies only:** MIT, Apache-2.0 or BSD. The few approved
  exceptions are listed in [`CLAUDE.md`](CLAUDE.md). Ask in an issue before
  adding anything else.
- **Windows, macOS and Linux.** Every feature has to work on all three.

## Tech stack

| Area | What we use |
| --- | --- |
| Language | Rust 2024 edition, stable toolchain (minimum 1.95) |
| UI | [GPUI](https://www.gpui.rs/) 0.3 and gpui-component 1.0 (Apache-2.0), plus a patched `gpui-base` in `third_party/` |
| Parsing | Our own Obsidian-Flavored Markdown scanner (`ofm`), `serde_yaml`, `regex` |
| Parallelism | `rayon`; file watching with `notify` |
| Math | MiTeX (patched, in `third_party/mitex`) to Typst, with the Libertinus Math font |
| Diagrams | merman (Mermaid in pure Rust), our own Excalidraw renderer, hayro for PDF pages |
| Audio | rodio (MP3, WAV, FLAC and OGG decoders only) |
| Plugins | WebAssembly through wasmi, an interpreter that also runs where JIT is not allowed |
| MCP | Our own stdio and Streamable HTTP server, compatible with obsidian-mcp |
| Updates | GitHub Releases, `latest.json` signed with minisign, ureq over the platform's TLS |

## Repository layout

```
crates/
  vault/      safe file access, etags, atomic writes, parallel listing, network-share detection
  ofm/        Obsidian-Flavored Markdown scanner (links, embeds, tags, headings, blocks…)
  resolve/    link resolution and rewriting links when notes move
  index/      parallel in-memory index (backlinks, tags, unresolved links) with a warm-start cache
  search/     Obsidian's search syntax: parser and parallel evaluator
  live/       watched, cached view of a vault (polls network shares)
  mcp/        MCP server with obsidian-mcp's 12 tools, a transaction journal, an HTTP transport
  math/       LaTeX to SVG
  diagram/    Mermaid, Excalidraw and PDF rendering
  graph/      graph-view data and force layout
  bases/      Obsidian Bases (.base files)
  dql/        Dataview query language and the Tasks plugin's queries
  plugins/    WebAssembly plugin host (ABI in docs/PLUGINS.md)
  update/     auto-update: release feed, signature check, download, install
  import/     importers: Notion's Markdown & CSV export to a vault
  export/     notes to PDF (through Typst) and self-contained HTML
  app_core/   UI-independent app logic: documents, workspace, settings, Live Preview, reading view…
  app/        the GPUI desktop app (rustnotes-app)
  cli/        the rustnotes CLI: index, search, mcp, recovery, import, export
  devtools/   synthetic vault generator, benchmarks, icon generator
tests/fixtures/vaults/   sample vaults used by the tests
third_party/             patched copies of upstream crates (see each NOTICE.md)
packaging/, scripts/     installers and release tooling
docs/                    PLUGINS.md (plugin ABI)
```

[`CLAUDE.md`](CLAUDE.md) describes each crate in detail. Keep it up to date
when you change how something works.

## Building

1. Install Rust with [rustup](https://rustup.rs/). The repository's
   `rust-toolchain.toml` selects the stable channel with `rustfmt` and `clippy`.
2. Install the platform build dependencies:
   - **Windows:** Visual Studio Build Tools with the C++ workload.
   - **macOS:** Xcode command line tools (`xcode-select --install`).
   - **Linux (Debian/Ubuntu):**
     ```sh
     sudo apt-get install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
       libvulkan-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev \
       libasound2-dev libssl-dev pkg-config
     ```
3. Build and run:
   ```sh
   cargo run -p app -- path/to/a/vault      # the desktop app
   cargo run -p rustnotes-cli -- index path/to/a/vault
   cargo run -p rustnotes-cli -- mcp --vault notes=/absolute/path/to/vault
   cargo run -p rustnotes-cli -- import notion Export.zip path/to/vault
   cargo run -p rustnotes-cli -- export path/to/vault Note.md Note.pdf
   ```

Without a vault path, the app reopens the last vault or shows the vault
manager. Try it on a copy of a vault, or on `tests/fixtures/vaults/basic`.

## Using RustNotes with AI assistants (MCP)

The installers include `rustnotes`, a command-line tool with a built-in
[MCP](https://modelcontextprotocol.io) server. It lets AI assistants read,
search and edit your vault, and works whether or not the app is open.

**Tools.** The server offers obsidian-mcp@2's twelve `obsidian_*` tools, with
the same names and arguments, so it can replace obsidian-mcp directly. It adds:

- `rustnotes_query_dataview`, for Dataview queries;
- `rustnotes_query_base`, for Bases;
- `rustnotes_backlinks`, for backlinks.

**Undo.** Every change is recorded in a journal in the vault's
`.obsidian-mcp/` folder, the same journal obsidian-mcp uses.
`rustnotes recovery list` shows the changes and `rustnotes recovery restore`
undoes one.

The quickest way to set this up is to ask your agent to follow
[`llms.txt`](https://lajennylove.github.io/RustNotes/llms.txt) (see "Set up
with your AI agent" above). By hand:

**Where the `rustnotes` command is:**

| System | Path |
|---|---|
| Windows | `C:\Program Files\RustNotes\rustnotes.exe` |
| macOS | `/Applications/RustNotes.app/Contents/MacOS/rustnotes` |
| Linux (`.deb`) | `/usr/bin/rustnotes` |
| Linux (AppImage) | The AppImage starts only the app. Use the `.deb`, or run the AppImage with `--appimage-extract` and use `squashfs-root/usr/bin/rustnotes`. |

Give each vault a short id and its absolute path: `--vault notes=/path/to/vault`.
Repeat `--vault` to serve several vaults. The vault's folder must contain
`.obsidian`.

**Claude Desktop, Cursor and other clients with an `mcpServers` file**
(macOS example):

```json
{
  "mcpServers": {
    "rustnotes": {
      "command": "/Applications/RustNotes.app/Contents/MacOS/rustnotes",
      "args": ["mcp", "--vault", "notes=/Users/me/Documents/Notes"]
    }
  }
}
```

On Windows use `"command": "C:\\Program Files\\RustNotes\\rustnotes.exe"` and
a path such as `"notes=C:\\Users\\me\\Documents\\Notes"`. Restart the client
after editing its config.

**Claude Code** (`-s user` makes it available in every project):

```sh
claude mcp add rustnotes -s user -- /Applications/RustNotes.app/Contents/MacOS/rustnotes mcp --vault notes=/Users/me/Documents/Notes
```

**Codex** (`~/.codex/config.toml`):

```toml
[mcp_servers.rustnotes]
command = "/Applications/RustNotes.app/Contents/MacOS/rustnotes"
args = ["mcp", "--vault", "notes=/Users/me/Documents/Notes"]
```

**OpenCode** (`~/.config/opencode/opencode.jsonc`):

```jsonc
{
  "mcp": {
    "rustnotes": {
      "type": "local",
      "command": ["/Applications/RustNotes.app/Contents/MacOS/rustnotes", "mcp", "--vault", "notes=/Users/me/Documents/Notes"]
    }
  }
}
```

**Over HTTP.** For clients that connect to a URL, or to share one server
between several clients, run:

```sh
rustnotes mcp --vault notes=/path/to/vault --http 127.0.0.1:9720
```

Then point the client at `http://127.0.0.1:9720/mcp`. The server sends
Streamable HTTP with JSON responses.

**HTTP access rules:**

- Without a token, only clients on the same machine (loopback) can connect.
- To allow other machines, set `RUSTNOTES_MCP_TOKEN` and bind to another
  address. Clients must then send `Authorization: Bearer <token>`.

To keep the server running, start it at login with launchd (macOS), a
systemd user service (Linux) or Task Scheduler (Windows).

**If the client lists no RustNotes tools:**

- **Is the server registered with this client?** Each AI app has its own
  config file. Setting up Claude Desktop doesn't set up OpenCode or Claude
  Code.
- **Does the server start?** Run the command from a terminal. It prints
  `rustnotes mcp: vault 'notes': watching true…` on stderr once the vault is
  listed.
- **Is the vault large, or in iCloud?** Listing it can take a while on first
  start. With `--http`, the port opens only after that.

## Checks

CI runs these on Windows, macOS and Linux for every push and pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- **MCP contract.** `crates/mcp/tests/contract.rs` replays responses recorded
  from obsidian-mcp 2.0.1 and must stay green. If you change the fixture
  vault, record the golden file again.
- **Performance.** `scripts/bench-compare.sh <base-ref>` builds both versions
  and compares them on a generated vault. It fails on slowdowns of more than
  10%, and CI runs it on pull requests. To benchmark by hand:
  ```sh
  cargo build --release -p devtools
  target/release/gen-vault /tmp/bench-vault 50000
  target/release/bench /tmp/bench-vault
  ```
  Never point `gen-vault` or `bench` at a real vault.
- **Parser changes.** Bump `ofm::VERSION` whenever the parser's output
  changes, so cached indexes are rebuilt.

## Contributing

1. Open an issue first for anything larger than a small fix, so we can agree
   on the approach.
2. Work on a branch, keep commits focused, and include tests. Logic belongs in
   a core crate or `app_core`; the `app` crate should only render and wire
   events.
3. Make sure `fmt`, `clippy` and `test` pass, then open a pull request that
   explains what changed and how you checked it. For UI changes, a screenshot
   helps.
4. Report security problems privately through GitHub's security advisories,
   not in a public issue.

By contributing, you agree that your work is licensed under the MIT license.

## Releases

Pushing a `v*` tag runs [`.github/workflows/release.yml`](.github/workflows/release.yml).
It builds the Windows MSI, the macOS DMG and the Linux AppImage and `.deb`,
and publishes them on the GitHub release together with a signed `latest.json`
for auto-update. Signing and notarization run only when their repository
secrets are set; the workflow file lists them.

## License

[MIT](LICENSE). Third-party notices are in each crate's `NOTICE.md`.

<p align="center">Made with Love and Rust from <a href="https://x.com/La_JennyLove">LaJennyLove</a> and Claude</p>
