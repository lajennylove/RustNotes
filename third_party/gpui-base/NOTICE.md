# gpui-base 1.0.0, modified for RustNotes

This is a copy of `gpui-base` 1.0.0 from crates.io
(https://github.com/longbridge/gpui-kit), Apache-2.0, see `LICENSE-APACHE`.
RustNotes uses it through `[patch.crates-io]` in the workspace `Cargo.toml`.

Changes (all marked `RustNotes:` in the source):

- `src/input/base/inline_tokens.rs`: inline tokens are allowed in the code
  editor (`EditorState`): `check_token_mode` and `install_tokens` no longer
  refuse `M::CODE_EDITOR`, and the token API (`set_tokens`, `tokens`, ...)
  is generated for `EditorMode` too. RustNotes' Live Preview shows Markdown
  markup through tokens.
- `src/input/base/token_presentation.rs`: `set_app_token_presentation` lets
  the application install the token renderer and click listener; a styled
  control's per-frame `install_token_presentation` then leaves them alone
  (gpui-component's `Editor` element offers no token renderer).
- `src/input/base/element.rs`: tokens drawn by such an application renderer
  are not clipped to their row, so an image or formula can extend over the
  spacer rows reserved below its line.

Nothing else is changed.
