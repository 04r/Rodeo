# rbx_binary 3.0.1, patched for rustudio

Vendored from crates.io (`rbx_binary` 3.0.1, part of
[rbx-dom](https://github.com/rojo-rbx/rbx-dom), MIT; `LICENSE.txt` is
upstream's license). Used through `[patch.crates-io]` in the root
`Cargo.toml`.

Changes, in `src/deserializer/state.rs` unless said otherwise (plus removing
unused `benches/`):

- Streaming class-level `PropTemplate` sharing (`PropColumn` / `TypeInfo::template_entries`):
  samples each `PROP` chunk on the fly, pulls the dominant property value per
  class into a shared `rbx_dom_weak::PropTemplate`, and writes only per-instance
  overrides before attaching the template in `finish()`.
- Tracks `written_keys` / `templated_keys` so property migrations and duplicate
  chunks preserve last-writer-wins semantics.
- Respects `RUSTUDIO_NO_SHARE_PROPS` to disable streaming template sharing for
  diagnostics.
- `src/core.rs`: text that isn't UTF-8 is read with a private-use character for
  each byte that isn't (U+10FE80 to U+10FEFF) and written back as those bytes.
  Upstream put U+FFFD in its place, or refused the file.

Why: Decoding 1M+ instance `.rbxl` places allocated ~4–5 GiB of duplicate
per-instance property vectors before `WeakDom::share_properties()` could run,
causing OOM kills on mobile/constrained environments.
