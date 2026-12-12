# AGENTS.md — working on Fluent Editor

## What this is

Fluent Editor is a free, local-first desktop editor for Mozilla Fluent
(`.ftl`) translation catalogs: Rust + egui/eframe on wgpu +
`fluent-syntax`. Core editing is fully offline: no server, database,
Electron, or translation APIs. The only network code is the optional,
explicitly user-triggered GitHub sync behind the `github` Cargo
feature (`src/github/`, manual only, never in the background) —
distributed binaries are built with it enabled, default `cargo build`
is not. The catalog/project layers are deliberately UI-independent.

## Build & verify (always run before committing)

```sh
cargo fmt --all
cargo clippy --all-targets --features screenshot,github -- -D warnings
cargo test
cargo test --features github
cargo build --release --features github     # release/CI configuration
```

The toolchain is pinned to 1.95 in `rust-toolchain.toml` (CI installs
exactly that, which also keeps `Swatinem/rust-cache` keys stable
across runs — don't float on `stable`). MSRV: `rust-version = 1.95`
in `Cargo.toml` — do not use newer std APIs (Clippy's
`incompatible_msrv` lint is part of `-D warnings`). Bump the pin, the
MSRV, and the lockfile together, only after verifying the whole
matrix above on the new toolchain.

Regenerate the README screenshot (needs a display or GPU readback):

```sh
cargo build --features screenshot
FLUENT_EDITOR_SCREENSHOT=assets/screenshot.png ./target/debug/fluent-editor sample-project
```

## Architecture

Single crate, two targets:

- **`src/lib.rs` → `fluent_editor` library (no GUI code)**
  - `src/catalog/model.rs` — owned AST (`Resource<String>`), `CatalogFile`
    (AST + original text + modified/copied tracking), pattern
    text⇄AST conversion, `apply_pattern_texts[_from]`, `sync_from`.
  - `src/catalog/render.rs` — surgical rendering + verification.
  - `src/catalog/validate.rs` — `validate_entry`, `validate_pattern_text`,
    placeholder/select/plural rules, `MessageStatus`.
  - `src/project.rs` — layout detection (`locales/`, `l10n/`, `i18n/`,
    root-level locales, single-locale root), progress, `create_language`,
    `apply_edit`, `sync_file`, **atomic conflict-checked saving**,
    effective `TranslationStatus` (validation + approval), per-locale/
    per-file stats, and the multilingual table model (`table_rows`,
    `filter_table_rows`, `sort_table_rows`, `apply_table_edit`).
  - `src/metadata.rs` — metadata storage, kept strictly separate from
    catalogs: remembered source locale (`.fluent-editor/project.meta`),
    untranslated-seed records (`.fluent-editor/state.tsv`), and
    approvals as deterministic per-catalog JSON files next to each
    catalog (`app.ftl` → `app.approvals.json`, message-ID-keyed
    source/translation hashes, schema-versioned — no
    timestamps/absolute paths). Stable FNV-1a hashing (never
    `DefaultHasher` — its output may change across Rust versions),
    lenient hand-rolled JSON parsing, legacy TSV approval migration.
  - `src/github/` — optional GitHub sync (`--features github` only):
    connection config/state (`.fluent-editor/github*.json`, never
    synced), layout/policy discovery, REST transport, three-way
    planning/merge, direct/fork push + PRs, import. See
    `docs/GITHUB_INTEGRATION.md`.
- **`src/main.rs` + `src/ui/` → binary (egui front-end)**
  - CLI parsing (`--project`, positional dir, `--help/--version`), then
    `eframe::run_native` with the wgpu renderer (no glow feature).
    The window icon comes from `assets/icons/fluent-editor-256.png`
    and the Wayland app id is `fluent-editor` (matches the Linux
    `.desktop` file).
  - `app.rs` state/layout/actions, `sidebar.rs`, `editor.rs` (detailed
    editor, keeps approval controls), `table.rs` (multilingual table),
    `overview.rs` (statistics), `layout.rs` (column allocation),
    `dialogs.rs`, `theme.rs`, `github.rs` (GitHub dialogs/jobs),
    `recent.rs` (welcome-screen recent projects).

Keep new catalog/project behavior in the library and cover it with tests
there (`tests/project.rs` uses temp dirs; unit tests live next to the
code). UI code should stay thin: borrow/derive state from the library,
don't reimplement catalog logic in widgets.

## Invariants — do not break these

1. **Never lose existing text.** Saving renders *surgical* edits into
   the original file text (`catalog/render.rs`): untouched lines —
   formatting, comments, even `Junk` — are copied verbatim. Never switch
   to whole-file `serializer::serialize` for existing files:
   `fluent-syntax`'s serializer drops `Junk` entries and normalizes all
   formatting. The rendered output is re-parsed and compared to the
   working AST before writing; if verification fails, refuse to write.
2. **Atomic, conflict-checked writes** (`project.rs::atomic_write` +
   `save_file`): temp file in the same directory, fsync, preserve
   permissions, rename. Refuse when the on-disk hash differs from the
   load-time hash.
3. **Empty is absent.** An empty pattern is *invalid Fluent*, so cleared
   translations remove the value/attribute/entry from the AST instead of
   storing empty patterns. New-locale files copy source text and mark
   those parts "copied" (untranslated) until edited.
4. **Comments & ids are sacred.** Message identifiers never change;
   translator/source comments are preserved (surgery keeps existing
   comment lines; inserted entries carry the source comment).
5. **No panics on user data.** Catalogs are user input: parse errors,
   invalid UTF-8, weird layouts etc. must become errors/diagnostics,
   not `unwrap()`s. (Unit tests may unwrap.)
6. **No network/secrets outside explicit GitHub sync.** Nothing
   phones home and nothing runs in the background; the only network
   code is the `github` feature's manual sync/import, and tokens live
   only in the env var, the OS keychain, or the session — never in
   project files, logs, commits, or PRs. The screenshot feature is
   docs-only and off by default.
7. **Review state lives outside the catalogs.** Approvals go in
   per-catalog `*.approvals.json` files (via `metadata.rs`), seeds in
   `.fluent-editor/state.tsv` — never into `.ftl` files. An approval
   is current only while its stored translation *and* source hashes
   match; edits on either side demote it to Needs Review
   automatically — don't delete the record, the hash comparison is
   the invalidation. **Identical source/target text counts as
   untranslated (Missing) until a current approval backs it**
   (terms exempt); `keep_source_and_approve` is the explicit escape
   hatch for intentionally identical strings. Seeds are honored on
   load only while the target text still equals the source text, so
   they self-expire after external edits. New languages must start
   at 0% translated *and stay there across reopens* (seed regression
   guard in `tests/project.rs`).

## Known quirks

- **fluent-syntax 0.12 `####` bug**: its full parser expects a space
  after the 3rd `#`, so standard `####` resource headers bag as `Junk`
  with a spurious error. `catalog/model.rs::parse_ftl` normalizes
  all-`####` junk blocks into `ResourceComment` entries (rendering
  surgical output keeps `####` verbatim; canonical output for *new*
  files writes `###`). Don't "fix" this by editing user files.
- **Col-0 select variants are legal Fluent** (`[one] …` at column 0);
  the segmenter in `render.rs` tracks brace depth for this, and the
  verify-before-write step is the final safety net.
- egui 0.38 renamed panels: use `Panel::left/top` + `CentralPanel`
  with `.show(ui, …)` (not `SidePanel`/`TopBottomPanel`/`show_inside`).
  `ui.columns` panics inside a horizontal layout with negative width —
  the message list is its own panel for this reason.

## Packaging & releasing

- Icons: `assets/icons/fluent-editor.svg` is the source of truth;
  PNG/ICO/ICNS are derived from it — regenerate, don't hand-edit the
  rasters. Templates live in `packaging/` (`macos/Info.plist` with a
  `__VERSION__` token, `linux/fluent-editor.desktop`,
  `windows/fluent-editor.rc` compiled by `build.rs` via
  `embed-resource`, a no-op off Windows).
- Release archives are assembled by `scripts/package_release.py`
  (stdlib only): macOS `.app` bundle in a `.zip`, Windows `.zip`,
  Linux `.tar.gz` with `.desktop` + icons; every archive carries
  `LICENSE`, `THIRD_PARTY_LICENSES.md`, `README.md`, `CHANGELOG.md`
  and the bundled-font license texts. Artifacts are unsigned and
  not notarized — the README says so and explains the first-launch
  prompts.
- Releases are manual only: `.github/workflows/release.yml`
  (`workflow_dispatch` with a tag) verifies the tag matches
  `Cargo.toml` and `CHANGELOG.md`, builds macOS Universal
  (aarch64+x86_64, `lipo`, ad-hoc codesigned), Windows x64 and
  Linux x64 with `--features github`, and publishes one draft
  release with all archives plus `SHA256SUMS.txt`. Never tag or
  publish unless explicitly asked.
- Caching: both workflows use `Swatinem/rust-cache` with a stable,
  version-independent `shared-key` — `dev-test` for CI, `release`
  for releases — so PR/CI and release compilations don't pollute
  each other, while every release reuses the previous release's
  compatible cache. Keep the keys stable when editing workflows.
- When dependencies change, regenerate `THIRD_PARTY_LICENSES.md`
  (`python3 scripts/generate-third-party-licenses.py`).

## Commits

Atomic, conventional-style messages (`feat(ui): …`, `fix(catalog): …`,
`docs: …`), one logical change per commit, always with fmt/clippy/tests
green. Do **not** push unless explicitly asked.
