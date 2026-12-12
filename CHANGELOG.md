# Changelog

All notable changes to Fluent Editor are documented here. The format
is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.0.0] - 2026-12-11

First public release.

### Added

- Desktop editor for Mozilla Fluent (`.ftl`) catalogs with three
  views: **Overview** (translation status and per-file progress),
  **Editor** (searchable message list with a source/translation
  detail view) and **Table** (all languages side by side,
  inline-editable).
- Automatic project layout detection (`locales/`, `l10n/`, `i18n/`,
  root-level locales, single-locale folders), a remembered source
  locale per project, and a recent-projects list on the welcome
  screen.
- Live validation of Fluent syntax, placeholders and message/term
  references, select expressions (exactly one default variant,
  `*[other]` for plurals, no duplicate or empty variants) and
  per-locale plural categories (as warnings).
- Review workflow with *Missing / Invalid / Translated / Approved /
  Needs Review* statuses. Approvals are stored as deterministic,
  Git-friendly per-catalog JSON files next to each catalog; editing
  the source or the translation demotes an approval to *Needs
  Review* automatically. Text identical to the source counts as
  untranslated until explicitly approved ("Keep source text &
  approve" for intentionally identical strings).
- One-click language creation: locale directory plus a catalog for
  every source file, starting at 0% translated — and staying there
  across reopens.
- Preservation-first saving: edits are rendered surgically into the
  original file text (untouched formatting, comments and even
  invalid `Junk` sections survive byte-for-byte), verified by
  re-parsing before writing, and saved atomically with
  conflict detection against on-disk changes.
- Optional GitHub sync (included in distributed binaries; enable
  with `--features github` when building from source): manual,
  explicit sync with a repository through the GitHub API — no
  clone. Maintainers push a shared or per-language branch and open
  a pull request; contributors push to their fork and open a
  cross-repository PR. Approval files stay local unless the
  repository opts in via `.fluent-editor/github-policy.json`.
  **Open from GitHub…** imports a repository's catalogs into a new
  local folder. See [docs/GITHUB_INTEGRATION.md](docs/GITHUB_INTEGRATION.md).
- Prebuilt downloads for macOS (Universal, Apple Silicon + Intel),
  Windows x64 and Linux x64, each with checksums
  (`SHA256SUMS.txt`), the MIT license text and third-party license
  notices ([THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)).

### Security

- Catalog files and remote repository content are treated as
  untrusted input throughout: bounded reads, path containment
  (symlinks and `../` escapes are refused), size caps, and no
  panics on malformed input.
- GitHub tokens are stored only in the OS keychain, the environment,
  or the session — never in project files, logs, commits or pull
  requests — and are redacted from error messages. Remote paths are
  contained to the catalog tree, ref updates are never force-pushed,
  and the API host is pinned to `api.github.com`.
- Release artifacts are built by a manual GitHub Actions workflow
  from the pinned Rust toolchain (1.95) with locked dependencies
  and a `cargo audit` gate in CI. Binaries are not code-signed or
  notarized (see the README's install notes).

[Unreleased]: https://github.com/fluent-editor/fluent-editor/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/fluent-editor/fluent-editor/releases/tag/v1.0.0
