# mitex 0.2.4 (patched)

From the `mitex` 0.2.4 crate on crates.io (https://github.com/mitex-rs/mitex,
commit f69eb43), Apache License 2.0, see `LICENSE`.

Changes:
- `src/converter.rs`, `convert_inner`: prints with the command spec it was
  given instead of always the default one, so a caller's spec can rename
  Typst symbols. Marked with a `RustNotes:` comment.
- `Cargo.toml`: no benches or dev-dependencies; `mitex-spec-gen` built with
  its `prebuilt` feature.
