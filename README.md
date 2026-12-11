# Fluent Editor

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

A free, open-source, **local-first desktop editor for Mozilla Fluent
(`.ftl`) translation catalogs**, written in Rust with
[egui](https://github.com/emilk/egui)/[eframe](https://github.com/emilk/egui)
(rendered via [wgpu](https://github.com/gfx-rs/wgpu)) and
[`fluent-syntax`](https://crates.io/crates/fluent-syntax).

No server, no database, no account, no network calls: you open a folder
on your own machine and edit. Your catalogs stay exactly where they are,
in exactly the format they already have.

![Fluent Editor](assets/screenshot.png)

## Features

- **Project opening** — native directory picker (or pass a folder on the
  command line), with automatic detection of `locales/`, `l10n/`, `i18n/`
  containers, root-level locale directories, and single-locale folders.
- **Sidebar** — source-locale picker, language list with translation
  progress bars and counts, and a file list flagging missing files,
  unsaved changes and parse errors.
- **Side-by-side editing** — source catalog on the left (read-only),
  your translation on the right, per message value and per attribute.
- **Search & filters** — full-text search over ids, source text,
  translations and comments, plus *Translated / Missing / Invalid*
  status filters.
- **New languages in one click** — creates the locale directory and a
  catalog for every source file, preserving comments/structure and
  marking strings as untranslated copies ready to translate.
- **Validation** — Fluent syntax errors are reported live; placeholders
  (`{ $name }`, message/term references, functions) must match the
  source; select expressions need exactly one default variant,
  `*[other]` for plurals, no duplicate or empty variants, and (as a
  warning) the plural categories your locale is expected to have.
- **Preservation-first saving** —
  - message identifiers, translator comments, terms and file structure
    are never rewritten gratuitously: saving replaces *only the entries
    you changed* in the original text, byte-for-byte elsewhere;
  - even invalid sections (`Junk`) of a file survive an edit to another
    message;
  - writes are atomic (temporary file + rename, permissions preserved)
    and refuse to overwrite a file that changed on disk since it was
    opened;
  - a rendered file is re-parsed and verified before writing — if
    anything would be lost, the save is refused instead.

## Try it

```sh
cargo run -- sample-project
```

`sample-project/` is a small demo project (en-US source with de/fr
translations — note the deliberately broken `{ $name }` placeholder in
`fr`). Or run without arguments and use **Open project…** to pick any
folder with this layout:

```text
your-project/
  locales/              (or l10n/, i18n/, or the project root itself)
    en-US/app.ftl       <- source catalogs
    fr/app.ftl          <- translations (absent messages fall back to source)
    de/…
```

CLI:

```text
fluent-editor [PROJECT_DIR]        open a project at startup
fluent-editor --project <DIR>      same, explicit form
fluent-editor --help / --version
```

Shortcuts: `Ctrl/⌘S` save all, `Ctrl/⌘O` open project.

## Build from source

Requires Rust ≥ 1.95 (stable toolchain with `rustfmt` + `clippy` for
development).

```sh
cargo build --release        # binary: target/release/fluent-editor
cargo fmt --all
cargo clippy --all-targets --features screenshot -- -D warnings
cargo test
```

On Linux you additionally need the native libraries winit links
against, e.g. on Debian/Ubuntu:

```sh
sudo apt install libwayland-dev libx11-dev libxkbcommon-x11-dev
```

macOS and Windows build with a plain Rust toolchain.

## How it works

The crate is split in two so the interesting logic has no GUI attached:

```text
src/
  lib.rs            constants + module roots
  catalog/
    model.rs        owned AST, pattern text conversion, edit application
    render.rs       surgical rendering of edits into the original text,
                    verified by re-parsing before any write
    validate.rs     placeholder/select/plural validation, message status
  project.rs        discovery of locales, progress, language creation,
                    atomic + conflict-checked saving
  ui/               egui front-end (binary only)
    app.rs          state, layout, actions
    sidebar.rs      locales / files / progress
    editor.rs       side-by-side message editor
    dialogs.rs      new-language & confirmation modals
  main.rs           CLI + eframe startup (wgpu renderer)
```

Status definitions:

| Status | Meaning |
| --- | --- |
| **Translated** | Present, non-empty, no validation errors (warnings allowed). |
| **Missing** | Absent, cleared, or still an untranslated copy of the source in this session. |
| **Invalid** | Present, but has validation errors (e.g. dropped placeholder). |

Terms (`-brand-name`) are editable but excluded from progress counts —
they are usually identical across locales by design.

### Limitations (current)

- One source tree per project; the source locale defaults to `en-US`
  (changeable in the sidebar).
- No Git/GitHub sync and no translation APIs — by design for now; the
  catalog/project layers are UI-independent so those can be added later
  without touching the editor.
- Very large catalogs (tens of thousands of messages in one file) are
  not virtualized yet.
- Cross-file message references are not resolved during validation.
- Plural-category expectations cover common locales and are *warnings*
  only; unknown locales get the generic select rules.

## Contributing

Issues and pull requests are welcome. Before sending a change, please
run:

```sh
cargo fmt --all
cargo clippy --all-targets --features screenshot -- -D warnings
cargo test
cargo build --release
```

See [AGENTS.md](AGENTS.md) for architecture notes and the invariants
(the most important one: never lose a translator's existing text).

## License

MIT — see [LICENSE](LICENSE).
