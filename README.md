<p align="center">
  <img src="crates/app/assets/icons/rustnotes.png" width="96" alt="RustNotes logo">
</p>

<h1 align="center">RustNotes</h1>

<p align="center">
  A fast, native notes app in Rust that opens Obsidian vaults unchanged.<br>
  <a href="https://lajennylove.github.io/RustNotes/">Product page</a> ·
  <a href="https://github.com/lajennylove/RustNotes/releases">Downloads</a> ·
  <a href="docs/PLAN.md">Plan</a>
</p>

This README is for people who want to build or work on RustNotes. For what
the app does, with screenshots, see the [product page](https://lajennylove.github.io/RustNotes/).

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
  app_core/   UI-independent app logic: documents, workspace, settings, Live Preview, reading view…
  app/        the GPUI desktop app (rustnotes-app)
  cli/        the rustnotes CLI: index, search, mcp, recovery
  devtools/   synthetic vault generator, benchmarks, icon generator
tests/fixtures/vaults/   sample vaults used by the tests
third_party/             patched copies of upstream crates (see each NOTICE.md)
packaging/, scripts/     installers and release tooling
docs/                    PLAN.md (roadmap) and PLUGINS.md (plugin ABI)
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
   ```

Without a vault path, the app reopens the last vault or shows the vault
manager. Try it on a copy of a vault, or on `tests/fixtures/vaults/basic`.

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
