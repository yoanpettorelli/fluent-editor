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
  unsaved changes and parse errors. The source locale you pick is
  **remembered per project** (you're asked once, on first opening an
  unsaved project) and restored on every reopen.
- **Side-by-side editing** — source catalog on the left (read-only),
  your translation on the right, per message value and per attribute.
- **Dashboard** — global translation and approval statistics per
  language and per catalog file, with summary cards and drill-in
  actions.
- **Multilingual table** — message keys as rows, languages as columns,
  for the selected file: inline value editing, search and status
  filtering, five sort orders, resizable columns (drag the header
  edges), a source-column toggle and per-language visibility controls.
- **Approvals & review** — messages distinguish *Missing*, *Translated*,
  *Approved* and *Needs Review*. Approving records the exact
  source+translation fingerprints in `.fluent-editor/state.tsv`
  (separate from the `.ftl` catalogs, saved immediately); editing
  either side afterwards automatically demotes the message to
  *Needs Review* until it's approved again.
- **Search & filters** — full-text search over ids, source text,
  translations and comments, plus *Missing / Invalid / Translated /
  Approved / Needs Review* status filters.
- **New languages in one click** — creates the locale directory and a
  catalog for every source file, preserving comments/structure. The
  new language starts **completely untranslated (0%)** — copied source
  text is tracked as untranslated seed data in the project metadata,
  so it stays untranslated after saving and reopening.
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
  .fluent-editor/         <- per-project editor metadata (not Fluent):
    project.meta            remembered source locale
    state.tsv               approval records + untranslated seeds
```

The `.fluent-editor/` directory is local bookkeeping only — no
translation content lives there, and the catalogs remain pure Fluent.
Committing it shares source-locale choice and approvals with your
team; ignoring it (add `.fluent-editor/` to `.gitignore`) keeps them
per-machine. Either way the editor recreates it when needed.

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
                    atomic + conflict-checked saving, effective
                    (approval-aware) message statuses, table model
  metadata.rs       per-project `.fluent-editor/` storage: remembered
                    source locale, approval fingerprints, untranslated
                    seeds (stable hashing, lenient parsing)
  ui/               egui front-end (binary only)
    app.rs          state, layout, actions
    sidebar.rs      locales / files / progress
    editor.rs       side-by-side message editor (+ approvals)
    table.rs        editable multilingual table view
    dashboard.rs    per-language / per-file statistics dashboard
    layout.rs       column-width allocation shared by table/dashboard
    dialogs.rs      new-language, source-picker & confirmation modals
  main.rs           CLI + eframe startup (wgpu renderer)
```

Status definitions:

| Status | Meaning |
| --- | --- |
| **Missing** | Absent, cleared, or still an untranslated copy of the source (including a freshly created language's scaffolded copies, tracked persistently). |
| **Invalid** | Present, but has validation errors (e.g. dropped placeholder). |
| **Translated** | Present, non-empty, no validation errors (warnings allowed), not yet approved. |
| **Approved** | Translated, and the stored approval fingerprints still match the current source and translation text exactly. |
| **Needs Review** | Was approved, but the translation or its source changed since — the approval no longer covers this text. |

Terms (`-brand-name`) are editable but excluded from progress counts —
they are usually identical across locales by design.

### Limitations (current)

- One source tree per project; on first opening a project without a
  remembered choice you pick the source locale (heuristic suggestion
  preselected), and it's remembered in `.fluent-editor/project.meta`
  afterwards (changeable anytime in the sidebar).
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
