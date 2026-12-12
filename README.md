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
  Recently opened projects are listed on the welcome screen (persisted
  in your OS config folder) so reopening is one click.
- **Sidebar** — Overview/Editor/Table navigation, language
  selection (progress statistics live in the Overview), the
  source-locale picker, and a file list flagging missing files,
  unsaved changes and parse errors. The source locale you pick is
  **remembered per project**
  (you're asked once, on first opening an unsaved project) and
  restored on every reopen.
- **Message editor** — search and status chips over a message list;
  the detail view shows the source text (read-only) above your
  translation field, per message value and per attribute, with live
  placeholder/plural validation.
- **Overview** — headline translation status for one language,
  summary tiles (languages, catalog files, approved, needs review)
  and per-file Translated/Approved progress; clicking a file opens
  it in the editor.
- **Multilingual table** — message keys as rows, languages as
  columns, across all catalog files (or one file via the *All files*
  filter): inline value editing (double-click a cell), search and
  status filtering, five sort orders, resizable columns
  (drag the header edges), a source-column toggle and per-language
  visibility controls in the *Languages* menu.
- **Approvals & review** — messages distinguish *Missing*, *Translated*,
  *Approved* and *Needs Review*. Approving records the exact
  source+translation content hashes in a Git-friendly JSON file next
  to each catalog (`fr/app.ftl` → `fr/app.approvals.json` — separate
  from the `.ftl` files, saved immediately, deterministic so diffs
  stay clean); editing either
  side afterwards automatically demotes the message to
  *Needs Review* until it's approved again. Text **identical to the
  source** counts as untranslated until explicitly approved — use
  **Keep source text & approve** for strings that are intentionally
  the same in every locale.
- **Optional GitHub sync** (`--features github`, off by default) —
  manual sync with a public/private repository through the GitHub
  API, no clone: maintainers push a persistent shared or
  per-language branch and open a PR directly; contributors push to
  their fork and open a cross-repository PR. Approval JSON stays
  local unless the repository opts in via
  `.fluent-editor/github-policy.json`. From the welcome screen,
  **Open from GitHub…** imports a repository's catalogs into a new
  local folder (no clone). See
  [docs/GITHUB_INTEGRATION.md](docs/GITHUB_INTEGRATION.md).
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
    fr/app.approvals.json <- approval hashes for fr/app.ftl (per catalog)
    de/…
  .fluent-editor/         <- per-project editor metadata (not Fluent):
    project.meta            remembered source locale
    state.tsv               untranslated seed records
```

Approvals live in the per-catalog `*.approvals.json` files (message-ID
keyed source/translation hashes, schema-versioned — designed so a
future GitHub synchronization can carry them without format changes);
committing those files shares approvals with your team, deleting one
simply drops that catalog's approvals. The `.fluent-editor/`
directory is the remaining local bookkeeping — no translation content
lives there, and the catalogs remain pure Fluent. Either way the
editor recreates missing metadata when needed.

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
  metadata.rs       project metadata storage: remembered source locale
                    (`.fluent-editor/project.meta`), untranslated seeds
                    (`state.tsv`), per-catalog approval JSON files
                    (stable hashing, lenient parsing, TSV migration)
  github/             optional GitHub sync (`--features github`): remote
                    layout/policy discovery, REST transport, three-way
                    planning and merge, direct/fork push + PRs
  ui/               egui front-end (binary only)
    app.rs          state, layout, actions
    sidebar.rs      navigation / locales / files / actions
    editor.rs       message editor view (+ approvals)
    table.rs        editable multilingual table view
    overview.rs     overview headline, tiles and per-file progress
    layout.rs       column-width allocation shared by table/overview
    dialogs.rs      new-language, source-picker & confirmation modals
  main.rs           CLI + eframe startup (wgpu renderer)
```

Status definitions:

| Status | Meaning |
| --- | --- |
| **Missing** | Absent, cleared, still an untranslated copy of the source (including a freshly created language's scaffolded copies, tracked persistently), or present but **identical to the source** without an approval backing it. |
| **Invalid** | Present, but has validation errors (e.g. dropped placeholder). |
| **Translated** | Present, non-empty, different from the source, no validation errors (warnings allowed), not yet approved. |
| **Approved** | Present and valid, and the stored approval hashes still match the current source and translation text exactly. Intentionally identical text reaches this state via **Keep source text & approve**. |
| **Needs Review** | Was approved, but the translation or its source changed since — the approval no longer covers this text. |

Terms (`-brand-name`) are editable but excluded from progress counts —
they are usually identical across locales by design.

### Limitations (current)

- One source tree per project; on first opening a project without a
  remembered choice you pick the source locale (heuristic suggestion
  preselected), and it's remembered in `.fluent-editor/project.meta`
  afterwards (changeable anytime in the sidebar).
- GitHub sync is optional and manual (`--features github`): it needs
  a fine-grained token stored in your OS keychain, saved-clean files,
  and never runs in the background. No translation APIs.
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
