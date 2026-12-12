# GitHub integration

**Status:** Implemented in `src/github/` behind the `github` Cargo
feature (`cargo run --features github` from source; off by default
there, but enabled in all distributed release binaries), with the
minimal egui front-end in `src/ui/github.rs` and regression tests
in `tests/github.rs`. This document was revised before coding to
cover maintainers *and* external contributors; §13 records what
the first implementation deliberately leaves out.

**Goal:** manual sync of an existing local project folder with a
public or private GitHub repository through the REST API — no
`git clone`, no git subprocess — for both audiences:

- **Maintainers** with write access push to a persistent
  translation branch in the upstream repository and open a
  same-repo pull request.
- **External contributors** without write access push the same
  branch shape to *their fork* and open a cross-repository pull
  request from it.
- **New users** can start from **Open from GitHub…** on the welcome
  screen: connect, validate/discover a repository, and import just
  its Fluent catalogs into a fresh local folder — no existing local
  project needed, and nothing is created upstream.

Offline use is unchanged: opening, editing, saving, and approving
never touch the network. Sync runs only from an explicit button,
on a worker thread, and only against a saved-clean project.

---

## 1. Decisions that shape everything

| Decision | Choice |
|---|---|
| Transport | GitHub REST API. Git Database endpoints (`blobs`/`trees`/`commits`/`refs`) make *one* commit per sync; Trees API provides manifests. Contents API is not the write path (one commit per file). |
| Clone | None. Only catalogs under the discovered/mapped prefix are read or written. |
| Auth | Fine-grained PAT (Contents + Pull requests, repo-selected), pasted once, stored in the OS keychain. Env-var and session-only fallbacks. GitHub App device flow is future work (§13). |
| Maintainer vs contributor | Auto-detected per repository from the user's permission level; overridable in the local connection config. Direct ⇒ upstream branch. Otherwise ⇒ fork branch + PR `head = <user>:<branch>`. |
| Branches | Shared (`fluent-editor/translations`) or per-language (`fluent-editor/<locale>`). Persistent, never force-pushed or auto-deleted, fast-forwarded after merge. |
| Approval metadata | **Local by default.** `*.approvals.json` (and every other editor file) is excluded from sync and from PRs unless the upstream repository opts in (§4). |
| Discovery | Catalog layout and source locale are auto-detected from the remote tree; the user may override the repository directory (prefix) and the source language. |

## 2. Existing architecture this builds on

- Library/binary split: all logic in `src/lib.rs` modules
  (`catalog/`, `project.rs`, `metadata.rs`); `src/ui/` is a thin
  egui shell. The new `src/github/` module follows the same rule —
  UI code only starts jobs and renders results.
- Reused as-is: surgical rendering + verification
  (`catalog/render.rs::render_file`), conflict-checked atomic
  writes (`project.rs::atomic_write`, load-time disk hash),
  stable FNV-1a entry fingerprints (`metadata.rs::entry_fingerprint`),
  deterministic approvals JSON rendering
  (`metadata.rs::render_approvals_json`), seed reconciliation and
  status derivation in `Project::open` (a pulled source change
  demotes approvals to Needs Review automatically).
- Invariants from `AGENTS.md` apply unchanged: never lose text,
  empty-is-absent, comments/ids sacred, no panics on user data
  (remote content is untrusted input), no secrets in project files.

## 3. Mapping a local folder to a repository

- **Directory (prefix):** path inside the repo that this project
  folder maps to (`""` = repo root, `"apps/web"`, …). Auto-detected
  when blank; manually settable in Connect.
- **Layout:** under the directory, a locales container
  (`locales/`, `l10n/`, `i18n/`, …) holding `<locale>/**/*.ftl`,
  or locale directories directly, or the directory itself as a
  single locale. Detection mirrors `Project::open` heuristics.
- **Source language:** suggested with the same heuristic
  (`en-US`, `en`, `en-*`, else first) and manually overridable;
  stored in the *local* connection config.
- **Sync scope — the only paths sync may touch:**
  - `<dir>/<locales_root>/<locale>/**/*.ftl` (single-locale:
    `<dir>/**/*.ftl`),
  - plus sibling `<catalog>.approvals.json` **only** when the
    shared-metadata policy (§4) is enabled upstream.
  - Never: `.fluent-editor/**` (config, state, seeds,
    `project.meta`), `github-policy.json`, anything outside the
    prefix, symlinks/submodules/executables (skipped with warning).

Local files come from a `Project` snapshot that first verifies
each catalog's disk hash still matches its load-time hash —
external edits abort sync with the existing reload guidance.

## 4. Shared-metadata policy (approvals)

**Default: local only.** Approval files stay in the user's folder
and never appear in a commit or pull request.

Maintainers opt in by committing a repository-level policy file —
read from the **base branch** before any sync, never written by
sync itself:

```json
{ "version": 1, "shared_metadata": true }
```

at `<dir>/.fluent-editor/github-policy.json` (falling back to
`/.fluent-editor/github-policy.json` at the repo root).

Detection precedence:

1. Explicit policy file on the base branch decides.
2. Else, if the base tree already tracks `*.approvals.json` under
   the directory, shared metadata is treated as enabled —
   existing upstream practice is respected, not stripped.
3. Else, local-only.

The Connect and Sync dialogs state which case applied. When
enabled, approvals sync like catalogs (per-message three-way
merge, §7); when disabled they are not fetched, compared, or
reported at all.

## 5. Local configuration and state (never synced)

- `.fluent-editor/github.json` — *local* connection config:
  owner/repo, manual directory override, discovered layout cache,
  source-language choice, base branch, branch mode, target mode.
  Schema-versioned, deterministic rendering, lenient parsing
  (a malformed file means "not connected", never a failed open).
  **Excluded from sync scope by construction**, so it can never
  leak into a contributor PR.
- `.fluent-editor/github-state.json` — per-machine bookkeeping:
  last synced head + per-file blob SHAs per branch. Advanced only
  after a fully successful sync. No secrets, no absolute paths.

Both files survive restarts and are reloaded automatically every
time the project is opened (the sidebar shows the restored
connection without reconnecting). Tokens are handled separately:
a token that passes Validate is moved straight into the OS
keychain (or kept session-only when *Remember* is unchecked) —
never into either JSON file — so reopening a project normally
needs no manual reconnect, unless the keychain entry was revoked
or the token expired.

## 6. Maintainers, contributors, branches, PRs

Target resolution (per sync, from the token's user):

1. The repo object's `permissions` block from
   `GET /repos/{owner}/{repo}` (already fetched):
   `admin`/`maintain`/`push` ⇒ **direct** (upstream) target.
2. Otherwise ⇒ **fork** target: ensure `<user>/<repo>` exists
   (`POST /repos/{owner}/{repo}/forks` if needed), push there.

The collaborators-permission endpoint is deliberately **not**
used for this: an earlier build called a malformed variant of it
(`/collaborator/permission/{user}` instead of
`/collaborators/{user}/permission`), which GitHub answers with
`403 Resource not accessible by personal access token`, aborting
the whole sync. Even spelled correctly it would be an unnecessary
dependency (it needs Metadata: Read and adds a failure mode) when
the repo response above already carries the token user's role.

`target: auto|direct|fork` in the local config overrides the
auto-detection (e.g. a maintainer who prefers contributing via
fork). Branch modes:

- **Shared:** one branch for all locales/source files.
- **Per-language:** `fluent-editor/<locale>` carrying only that
  locale's files; source catalogs are pulled from the base branch
  and excluded from its pushes. The Sync dialog syncs the
  currently selected language.

Branches are created at the base head when missing, are never
force-pushed (`PATCH …/git/refs/…` with `force: false` — also the
compare-and-swap on the head), and after a merge the next sync
builds on the new base head (the old branch is its ancestor, so
the update stays a legal fast-forward).

PRs: list open PRs for the head first (no duplicates after a
retry), then create with title `Translations: <locale…>` and a
body containing only locales/file counts. Direct:
`head = <branch>`. Fork: `head = <user>:<branch>`,
`maintainer_can_modify: true`. `Shared` mode with
`branch == base` (direct-to-main, explicit opt-in) skips the PR.

## 7. Synchronization

Pure planning over three manifests (path → blob SHA/size/mode):
local disk, remote target branch, and the merge-base tree
(`compare/{base}...{head}` → `merge_base_commit`).

| Relation to base | Action |
|---|---|
| local == remote | unchanged |
| remote == base, local differs | upload |
| local == base, remote differs | download |
| both differ, equal result | mark synced |
| both differ | entry-level merge (§below) or conflict |
| deleted on one side only | conflict (catalogs); approvals-file deletion is a normal upload when shared. A locally absent file that was never synced (§5 state) is a download, not a deletion |

`.ftl` merge compares canonical `(EntryKey, PatternPart)` texts
and entry comments across base/local/remote, then renders the
merged AST onto the remote text through the existing surgical
renderer — verification failure is a conflict, never a write.
Approvals (when shared) merge per message id over their hashes;
approval records are never adjusted by a merge, so edited text
correctly falls back to Needs Review. Preview-then-confirm
precedes all writes; downloads are staged, parsed, and verified
in memory before any file is written, then the project reloads.

## 8. API surface

| Purpose | Endpoint |
|---|---|
| Identity / permissions | `GET /user`, `GET /repos/{o}/{r}` (role from its `permissions` block) |
| Heads / compare | `GET …/git/ref/heads/{b}`, `GET …/compare/{base}...{head}` |
| Manifest | `GET …/git/trees/{sha}?recursive=1` (subtree walk if `truncated`) |
| Download | `GET …/git/blobs/{sha}` (base64 → bytes, SHA-1 verified, strict UTF-8) |
| Upload (one commit) | `POST …/git/blobs` → `POST …/git/trees` (`base_tree`, `sha:null` deletes) → `POST …/git/commits` → `PATCH …/git/refs/heads/{b}` (`force:false`) |
| Fork | `GET/POST /repos/{o}/{r}/forks`, `GET /repos/{user}/{r}` |
| PRs | `GET …/pulls?head=…&state=open`, `POST …/pulls` |

Host is pinned to `https://api.github.com` (a cloned folder's
config must never redirect the token); Authorization headers are
never sent to redirect targets, because downloads go through
blobs, not signed URLs.

API failures are displayed with the failing endpoint
(`METHOD /path`), the HTTP status, and the least-privilege
permission that endpoint needs (e.g. Contents: Read and write for
git writes, Pull requests: Read and write for PR creation,
Metadata: Read for repo lookup) — GitHub's own message is preserved
and the token is redacted before display.

Limits respected: authenticated 5,000 req/hr shared budget
(typical sync: 10–30 requests), `Retry-After`/reset handling with
bounded backoff on idempotent calls only, ref updates never
blindly retried (422 ⇒ re-plan), per-file size caps enforced from
tree metadata before download, HTTP timeouts, and a hard
`force: false` on every ref update.

## 9. Authentication

MVP: fine-grained PAT — **Contents: Read and write**,
**Pull requests: Read and write**, repo-selected, expiry per
org policy. Storage precedence: `FLUENT_EDITOR_GITHUB_TOKEN`
env → OS keychain (`keyring` crate) → session-only paste.
Tokens never enter project files, logs, error text (redacted),
commit messages, or PR bodies. Classic PATs and OAuth-App
device flow (coarse all-repo `repo` scope) are rejected;
GitHub App device flow needs an installation-friction spike
first (§13). Unauthenticated read-only pull of public repos is
not offered — the 60 req/hr IP budget is too small to build on.

## 10. UI (minimal)

The welcome screen gains **Open from GitHub…** next to
**Open a project folder…** (feature builds only). The sidebar
gains a `GITHUB` section (connection summary, Sync…,
Connect…, last-result line). Three dialogs, following existing
patterns: **Connect** (owner/repo, optional directory override,
optional base branch, branch/target mode, password field,
Validate & discover → source-language picker → Save); **Sync**
(preview groups: upload/download/merged/conflicts/
skipped, policy notice, commit message, PR checkboxes, progress
from a single worker thread; jobs run to completion or timeout —
there is no cancel button in this iteration); and **Open from
GitHub** (repository + token, Validate & discover, source
picker, a destination parent folder — the project is created as
`<parent>/<repo>`, must not exist or be empty, and is cleaned up
if writing fails — then Import, which downloads only the scoped
catalogs, writes the local config/state, and opens the folder).
No new views, no shortcuts, no polling: sync/import is manual, and
with the feature disabled the UI is exactly as before. All dialogs
(the GitHub ones and the app's own modals) share the themed
components in `src/ui/theme.rs` (`dialog_window`,
`primary_button`/`secondary_button`/`danger_button`/`ghost_button`,
`text_input`/`password_input`, `styled_combo`, `field_label`,
`error_label`/`muted_label`, `job_row`). Sync failures are shown
inside the Sync dialog (not only in the sidebar behind it), the
preview shows spinner/loading from the moment it is requested,
Refresh is disabled while a job runs, and the preview header names
the target repository, branch, and base before anything is
published. External links (Create token, PR links) go through
`open_external_url`, which uses the platform opener
(`open`/`xdg-open`/`rundll32`) with an egui fallback.

## 11. Code layout

Feature-gated (`github` in `Cargo.toml`: ureq/rustls, serde,
serde_json, sha1, base64, keyring — used only inside `src/github/`):

```
src/github/config.rs    local github.json, validation, path mapping
src/github/discover.rs  remote tree -> layout, locales, source suggestion
src/github/policy.rs    shared-metadata detection ( §4 )
src/github/auth.rs      CredentialStore: env / keyring / session
src/github/client.rs    GitHubTransport trait + ureq HttpTransport
src/github/manifest.rs  tree filtering to sync scope, blob SHA-1
src/github/plan.rs      three-way classification
src/github/merge.rs     .ftl / approvals three-way merge
src/github/sync.rs      orchestration: resolve target, preview, execute,
                        plus read-only import_catalogs for first open
src/github/state.rs     github-state.json (local only)
src/ui/github.rs        job state + Connect/Sync/Import dialogs (binary only)
```

Small additions: `Project::local_sync_files()` snapshot in
`project.rs`, strict approvals parsing helper in `metadata.rs`,
raw-segment helper in `catalog/render.rs` for the merge guard.

## 12. Testing

- Unit: config/ref validation, discovery shapes (containers,
  root locales, single locale, auto-prefix scoring, manual
  overrides), policy precedence (explicit file > existing tracked
  approvals > local default), plan classification table, merge
  triples (disjoint/conflict/delete-vs-edit/comments/CRLF/`####`),
  blob SHA vectors, redaction.
- Engine integration against an in-memory fake transport
  (`tests/github.rs`): maintainer direct push+PR, contributor
  fork push+cross-repo PR, approvals excluded from the PR/commit
  by default and included only when policy enables them,
  per-language scoping, head-moved CAS re-plan, duplicate-PR
  avoidance, token never in errors, import scope/policy and
  manual directory/source selection; UI unit tests cover import
  destination rules and write-then-open.
- Project integration: snapshot conflict on external edit;
  pulled source demoting approvals; new language staying 0%.
- Manual smoke: public + private throwaway repos, protected
  base rejection, read-only token. No live-API tests in CI.

## 13. Deliberate non-goals / later work

GitHub App device flow (needs the installation spike), browsing
or listing repositories (the user types/pastes owner/repo),
signed commits (API commits can't use the user's keys), GHES
hosts, SHA-256 repos, anything outside translation files,
branch deletion, auto-sync. Per-entry conflict choosing is
deferred (§7 lists conflicts; whole-file resolutions only).
