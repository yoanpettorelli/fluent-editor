# Contributing to Fluent Editor

Thanks for your interest! Issues and pull requests are welcome. Please
be respectful and constructive — this is a small volunteer project.

## Getting set up

You need Rust. The exact toolchain is pinned in
[`rust-toolchain.toml`](rust-toolchain.toml) (1.95, matching the MSRV
in `Cargo.toml`); if you use rustup, running any `cargo` command in
this directory installs and selects it automatically:

```sh
rustup toolchain install   # installs the pinned toolchain + components
```

On Linux you additionally need the native libraries winit links
against, e.g. on Debian/Ubuntu:

```sh
sudo apt install libwayland-dev libx11-dev libxkbcommon-x11-dev libdbus-1-dev pkg-config
```

macOS and Windows build with a plain Rust toolchain.

## Build, test, verify

```sh
cargo build --release                        # default build (no GitHub sync)
cargo build --release --features github      # what distributed binaries use
cargo fmt --all
cargo clippy --all-targets --features screenshot,github -- -D warnings
cargo test                                   # default features
cargo test --features github
```

All of the above must pass before a change is merged. CI runs the same
checks on every pull request.

## Project rules worth knowing

- The catalog/project logic lives in the library (`src/lib.rs`,
  `src/catalog/`, `src/project.rs`, `src/metadata.rs`,
  `src/github/`) with tests next to the code and in `tests/`. The
  egui front-end in `src/ui/` stays thin and does not reimplement
  catalog logic.
- **Never lose existing text.** Saving renders surgical edits into the
  original file text and verifies the result before writing; see
  [AGENTS.md](AGENTS.md) for the full invariant list.
- Catalogs are user input: no panics on malformed files — turn
  problems into errors or diagnostics.
- Add tests for behavior changes in the library (`tests/project.rs`,
  `tests/github.rs` use temp dirs / fake transports).

## Pull requests

- One logical change per PR; atomic, conventional-style commit
  messages (`feat(ui): …`, `fix(catalog): …`, `docs: …`).
- Run the verification commands above and keep them green.
- Update [README.md](README.md) when user-visible behavior changes,
  and add a bullet under `## [Unreleased]` in
  [CHANGELOG.md](CHANGELOG.md).
- If you change dependencies, regenerate
  [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) with
  `python3 scripts/generate-third-party-licenses.py`.
- To regenerate the README screenshot (needs a display):

  ```sh
  cargo build --features screenshot
  FLUENT_EDITOR_SCREENSHOT=assets/screenshot.png ./target/debug/fluent-editor sample-project
  ```

## Licensing

Fluent Editor is MIT licensed (see [LICENSE](LICENSE)). By
contributing, you agree your contributions are licensed under the
same terms. For security issues, see [SECURITY.md](SECURITY.md) —
please do not open a public issue for vulnerabilities.
