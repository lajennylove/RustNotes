# RustNotes

A fast, native Rust notes app that opens Obsidian vaults unchanged. MIT licensed.
The full plan and roadmap are in `docs/PLAN.md`.

## Rules that must not break
- **The vault is the source of truth.** Never write caches or app state into a vault. Only `.md`, `.canvas`, `.base`, attachments and `.obsidian/*.json` are touched.
- **Byte-exact saves.** Never reformat what the user didn't edit: keep line endings, frontmatter order and quoting.
- **External writers exist** (obsidian-mcp, git, Obsidian itself). Check the SHA-256 etag before every write (`vault::Vault::write` with `if_match`).
- Leave `.obsidian/`, `.obsidian-mcp/`, `.git/` and `.trash/` alone (`vault::RESERVED_DIRS`).
- Core crates (`vault`, `ofm`, and future `index`, `search`, `mcp`, `app_core`) must not depend on GPUI, so mobile stays possible.
- Compatibility comes from public sources: Obsidian Help docs, the JSON Canvas spec, the MIT `obsidian-api` typings, and real vault files. Do not copy code from Obsidian or from Zed's GPL/AGPL crates. Use only MIT, Apache or BSD dependencies.

## Layout
- `crates/vault` — safe file access, etags, atomic writes, note listing.
- `crates/ofm` — Obsidian-Flavored Markdown scanner: frontmatter, wikilinks, embeds, Markdown links, tags, headings, block ids.
- `crates/cli` — `rustnotes index <vault>`: read-only summary of a vault.
- `tests/fixtures/vaults/` — sample vaults used by tests.

## Commands
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo run -p rustnotes-cli -- index <path-to-vault>`
