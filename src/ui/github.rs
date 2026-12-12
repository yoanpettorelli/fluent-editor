//! GitHub connection/sync UI (feature `github` only).
//!
//! Two dialogs (Connect, Sync) plus sidebar state. All network work
//! runs on a single worker thread feeding `JobEvent`s through a
//! channel; the UI thread only polls events, writes downloaded
//! files, and reloads the project.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use eframe::egui::{self, Context};

use fluent_editor::github::auth::{CredentialStore, KeyringStore, resolve_token};
use fluent_editor::github::client::HttpTransport;
use fluent_editor::github::config::{BranchMode, RemoteConfig, TargetMode, normalize_repo_dir};
use fluent_editor::github::sync::{
    ConnectInfo, ImportOutcome, SyncOutcome, SyncPreview, SyncRequest, TargetKind, execute_sync,
    import_catalogs, preview_sync, validate_and_discover,
};

use super::app::FluentEditorApp;
use super::theme::{
    ACCENT, INK, MUTED, danger_button, dialog_window, error_label, field_label, ghost_button,
    job_row, muted_label, password_input, primary_button, secondary_button, semi, styled_combo,
    text, text_input,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum JobKind {
    Connect,
    Preview,
    Execute,
    Import,
}

struct Job {
    rx: Receiver<JobEvent>,
    label: String,
    kind: JobKind,
    /// Context captured at spawn time. Poll-time application must use
    /// these — never whatever project/form happens to be current when
    /// the worker finishes (switching projects mid-sync used to write
    /// one project's downloads into another).
    root: Option<PathBuf>,
    generation: u64,
    form_key: String,
    import_parent: Option<PathBuf>,
    /// Token the job was started with, so a token pasted/edited while
    /// the job runs is never persisted by accident.
    token: Option<String>,
}

enum JobEvent {
    Connect(Result<ConnectInfo, String>),
    Preview(Result<SyncPreview, String>),
    Execute(Result<SyncOutcome, String>),
    Import(Result<ImportOutcome, String>),
}

pub struct GithubUiState {
    pub config: Option<RemoteConfig>,
    pub show_connect: bool,
    pub show_sync: bool,
    pub show_import: bool,
    /// Parent folder chosen for "Open from GitHub"; the project is
    /// created as `<parent>/<repo>`.
    import_parent: Option<PathBuf>,
    // Connect form.
    owner: String,
    repo: String,
    directory: String,
    base_branch: String,
    token: String,
    remember_token: bool,
    branch_mode_idx: u32,
    shared_branch: String,
    per_locale_prefix: String,
    target_mode_idx: u32,
    connect_info: Option<ConnectInfo>,
    connect_error: Option<String>,
    connect_validated_key: String,
    source_choice: Option<String>,
    // Sync form.
    preview: Option<SyncPreview>,
    /// Last preview/execute failure, shown inside the Sync dialog
    /// (the sidebar notice is hidden behind the modal window).
    sync_error: Option<String>,
    /// The failure was "no token": the dialog offers Connect….
    sync_needs_token: bool,
    commit_message: String,
    open_pr: bool,
    draft_pr: bool,
    // Shared.
    job: Option<Job>,
    session_token: Option<String>,
    notice: Option<String>,
    notice_error: bool,
    pr_url: Option<String>,
    /// Root of the project jobs snapshot against (set on load).
    project_root: Option<PathBuf>,
    /// Bumped on every project load; jobs capture the generation at
    /// spawn and stale outcomes are dropped at poll time.
    generation: u64,
    /// Cached keychain presence (avoids an IPC lookup every frame).
    keychain_has_token: bool,
    /// Snapshot hashes (repo path → hash of the local text at execute
    /// spawn, `None` = absent) re-verified before downloads are written.
    download_expected: BTreeMap<String, Option<u64>>,
}

impl Default for GithubUiState {
    fn default() -> Self {
        Self::new()
    }
}

impl GithubUiState {
    pub fn new() -> Self {
        Self {
            config: None,
            show_connect: false,
            show_sync: false,
            show_import: false,
            import_parent: None,
            owner: String::new(),
            repo: String::new(),
            directory: String::new(),
            base_branch: String::new(),
            token: String::new(),
            remember_token: true,
            branch_mode_idx: 0,
            shared_branch: "fluent-editor/translations".into(),
            per_locale_prefix: "fluent-editor/".into(),
            target_mode_idx: 0,
            connect_info: None,
            connect_error: None,
            connect_validated_key: String::new(),
            source_choice: None,
            preview: None,
            sync_error: None,
            sync_needs_token: false,
            commit_message: String::new(),
            open_pr: true,
            draft_pr: false,
            job: None,
            session_token: None,
            notice: None,
            notice_error: false,
            pr_url: None,
            project_root: None,
            generation: 0,
            keychain_has_token: false,
            download_expected: BTreeMap::new(),
        }
    }

    pub fn load_for_project(&mut self, root: &Path) {
        self.config = fluent_editor::github::config::load_config(root);
        self.preview = None;
        self.sync_error = None;
        self.sync_needs_token = false;
        self.connect_info = None;
        self.connect_error = None;
        self.notice = None;
        self.pr_url = None;
        self.show_connect = false;
        self.show_sync = false;
        self.show_import = false;
        self.project_root = Some(root.to_path_buf());
        self.generation += 1;
        self.download_expected.clear();
        self.refresh_keychain_cache();
    }

    pub(crate) fn refresh_keychain_cache(&mut self) {
        self.keychain_has_token = KeyringStore.get().is_some();
    }

    /// Whether a background job is running.
    pub(crate) fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    /// Kind of the running job, if any.
    pub(crate) fn job_kind(&self) -> Option<JobKind> {
        self.job.as_ref().map(|j| j.kind)
    }

    fn form_key(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.owner.trim(),
            self.repo.trim(),
            self.directory.trim(),
            self.base_branch.trim()
        )
    }

    fn form_config(&self) -> Result<RemoteConfig, String> {
        let (owner, repo) = parse_owner_repo(&self.owner, &self.repo);
        let directory = normalize_repo_dir(&self.directory).map_err(|e| e.to_string())?;
        let base_branch = {
            let b = self.base_branch.trim();
            if b.is_empty() {
                None
            } else {
                Some(b.to_string())
            }
        };
        let branch_mode = if self.branch_mode_idx == 1 {
            BranchMode::PerLocale {
                prefix: self.per_locale_prefix.clone(),
            }
        } else {
            BranchMode::Shared {
                branch: self.shared_branch.clone(),
            }
        };
        let target_mode = match self.target_mode_idx {
            1 => TargetMode::Direct,
            2 => TargetMode::Fork,
            _ => TargetMode::Auto,
        };
        let mut config = RemoteConfig::new(owner, repo);
        config.directory = directory;
        config.base_branch = base_branch;
        config.branch_mode = branch_mode;
        config.target_mode = target_mode;
        // Preserve previously discovered layout/source when the
        // identity fields have not changed since validation.
        if self.form_key() == self.connect_validated_key
            && let Some(info) = &self.connect_info
        {
            config.apply_layout(&info.discovered);
            config.source_locale = self.source_choice.clone().or_else(|| {
                if info.source_locale.is_empty() {
                    None
                } else {
                    Some(info.source_locale.clone())
                }
            });
        } else if let Some(existing) = &self.config
            && existing.owner == config.owner
            && existing.repo == config.repo
        {
            config.locales_root_rel = existing.locales_root_rel.clone();
            config.single_locale = existing.single_locale;
            config.source_locale = existing.source_locale.clone();
        }
        config.validate().map_err(|e| e.to_string())?;
        Ok(config)
    }

    /// Config for an import: the validated form values, but always
    /// with the default shared branch / auto target (importing is
    /// read-only; branch choices belong to the first sync).
    fn import_config(&self) -> Result<RemoteConfig, String> {
        let mut config = self.form_config()?;
        config.branch_mode = BranchMode::default();
        config.target_mode = TargetMode::Auto;
        Ok(config)
    }

    /// Move a freshly validated form token into secure storage:
    /// OS keychain when "remember" is checked (falling back to a
    /// session-only copy if the keychain is unavailable), else
    /// session-only. The form field is cleared either way, so the
    /// token survives restarts without a second Save click.
    fn persist_token_field(&mut self, store: &dyn CredentialStore) {
        let token = self.token.trim().to_string();
        if token.is_empty() {
            return;
        }
        self.persist_token_value(&token, store);
        self.token.clear();
    }

    /// Persist an explicit token value (the one a job was started with,
    /// captured at spawn — never whatever is typed into the field when
    /// the job happens to finish).
    fn persist_token_value(&mut self, token: &str, store: &dyn CredentialStore) {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        if self.remember_token && store.set(token).is_ok() {
            self.session_token = None;
        } else {
            self.session_token = Some(token.to_string());
        }
    }

    fn resolved_token(&self) -> Option<String> {
        let session = if !self.token.trim().is_empty() {
            Some(self.token.as_str())
        } else {
            self.session_token.as_deref()
        };
        resolve_token(&KeyringStore, session).0
    }

    /// Start the single background job. Returns `false` (without
    /// dropping the request silently) when a job is already
    /// running — callers surface that in their dialog.
    fn spawn<F>(
        &mut self,
        label: &str,
        kind: JobKind,
        ctx: &Context,
        token: Option<String>,
        work: F,
    ) -> bool
    where
        F: FnOnce() -> JobEvent + Send + 'static,
    {
        if self.job.is_some() {
            return false;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let event = work();
            let _ = tx.send(event);
            ctx.request_repaint();
        });
        self.job = Some(Job {
            rx,
            label: label.to_string(),
            kind,
            root: self.project_root.clone(),
            generation: self.generation,
            form_key: self.form_key(),
            import_parent: self.import_parent.clone(),
            token,
        });
        true
    }

    /// Record a sync failure where the user can see it: inside the
    /// Sync dialog, plus the sidebar notice once it closes.
    fn fail_sync(&mut self, message: String) {
        self.sync_error = Some(message.clone());
        self.set_notice(message, true);
    }

    fn set_notice(&mut self, message: String, error: bool) {
        self.notice = Some(message);
        self.notice_error = error;
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn notice_is_error(&self) -> bool {
        self.notice_error
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
        self.pr_url = None;
    }

    pub fn pr_url(&self) -> Option<&str> {
        self.pr_url.as_deref()
    }
}

fn parse_owner_repo(owner: &str, repo: &str) -> (String, String) {
    let clean = |s: &str| {
        s.trim()
            .trim_start_matches("https://github.com/")
            .trim_start_matches("http://github.com/")
            .trim_end_matches('/')
            .to_string()
    };
    let owner = clean(owner);
    let repo = clean(repo);
    if let Some((o, r)) = owner.split_once('/')
        && repo.is_empty()
    {
        return (o.to_string(), r.to_string());
    }
    if let Some((o, r)) = repo.split_once('/')
        && owner.is_empty()
    {
        return (o.to_string(), r.to_string());
    }
    (owner, repo)
}

const TOKEN_URL: &str = "https://github.com/settings/personal-access-tokens/new";

/// Only plain https URLs on github.com may be handed to the OS opener.
/// (The URLs come from the API response; pinning the host keeps a
/// compromised/fake response from phish-opening arbitrary sites.)
fn is_safe_http_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() || url.chars().any(|c| c.is_whitespace() || (c as u32) < 0x20) {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    // No userinfo tricks (`https://github.com@evil/…`).
    !authority.contains('@') && authority.eq_ignore_ascii_case("github.com")
}

/// Whether `text` contains the resolved token itself or anything shaped
/// like a GitHub token (used to keep tokens out of commit messages,
/// which are pushed verbatim).
fn message_looks_like_token(text: &str, token: &str) -> bool {
    if !token.is_empty() && text.contains(token) {
        return true;
    }
    ["github_pat_", "ghp_", "gho_", "ghu_", "ghs_", "gcr_"]
        .iter()
        .any(|prefix| text.contains(prefix))
}

/// Open `url` in the system browser. `Context::open_url` alone is
/// unreliable in this eframe configuration (no default features),
/// so try the platform opener first and fall back to egui.
pub(crate) fn open_external_url(ctx: &Context, url: &str) {
    if !is_safe_http_url(url) {
        return;
    }
    let opened = {
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open").arg(url).spawn().is_ok()
        }
        #[cfg(target_os = "windows")]
        {
            std::process::Command::new("rundll32")
                .arg("url.dll,FileProtocolHandler")
                .arg(url)
                .spawn()
                .is_ok()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::process::Command::new("xdg-open")
                .arg(url)
                .spawn()
                .is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    };
    if !opened {
        ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
    }
}

/// Fold a fresh preview into the UI state: keep a commit message
/// the user already edited, and clear any previous sync error.
fn apply_preview_result(state: &mut GithubUiState, preview: SyncPreview) {
    if state.commit_message.trim().is_empty() {
        state.commit_message = preview.suggested_message.clone();
    }
    state.sync_error = None;
    state.sync_needs_token = false;
    state.preview = Some(preview);
}

/// Folder an import creates/uses: `<parent>/<repo>`.
fn import_target(parent: &Path, repo: &str) -> PathBuf {
    parent.join(repo)
}

/// An import target must not exist yet, or be an empty directory —
/// importing never overwrites an existing workspace.
fn destination_usable(target: &Path) -> Result<(), String> {
    if !target.exists() {
        return Ok(());
    }
    if !target.is_dir() {
        return Err(format!(
            "{} exists and is not a folder; choose another destination.",
            target.display()
        ));
    }
    match std::fs::read_dir(target) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                Err(format!(
                    "{} is not empty; importing would clash with its contents. Choose an empty or new folder.",
                    target.display()
                ))
            } else {
                Ok(())
            }
        }
        Err(e) => Err(format!("cannot read {}: {e}", target.display())),
    }
}

/// Write an import outcome into `target` (catalogs, local GitHub
/// config, initial sync state). On failure, a folder created by
/// this call is removed again so the user can simply retry.
fn write_import(target: &Path, outcome: &ImportOutcome) -> Result<(), String> {
    destination_usable(target)?;
    let mut written: Vec<PathBuf> = Vec::new();
    let mut write = || -> Result<(), String> {
        // Re-check right before writing (the usable check above raced
        // the whole fetch), and contain every destination under the
        // target root before touching the filesystem.
        destination_usable(target)?;
        for file in &outcome.files {
            let dest = target.join(&file.local_rel);
            fluent_editor::project::ensure_contained(target, &dest)
                .map_err(|e| format!("{}: {e}", file.repo_path))?;
            fluent_editor::project::atomic_write_under_root(target, &dest, &file.text)
                .map_err(|e| format!("{}: {e}", file.repo_path))?;
            written.push(dest);
        }
        fluent_editor::github::config::save_config(target, &outcome.config)
            .map_err(|e| e.to_string())?;
        written.push(fluent_editor::github::config::config_path(target));
        let branch = outcome
            .config
            .branch_for(None)
            .unwrap_or_else(|_| format!("fluent-editor/{}", outcome.source_locale));
        let mut state = fluent_editor::github::state::SyncState::new();
        state.branches.insert(
            branch,
            fluent_editor::github::state::BranchState {
                last_synced_commit: outcome.base_head.clone(),
                files: outcome.blob_shas.clone(),
            },
        );
        fluent_editor::github::state::save_state(target, &state).map_err(|e| e.to_string())?;
        written.push(fluent_editor::github::state::state_path(target));
        Ok(())
    };
    match write() {
        Ok(()) => Ok(()),
        Err(e) => {
            // Remove only what this call wrote (a pre-existing empty
            // target may contain files another process added while we
            // worked — never delete recursively), then the now-empty
            // directories we created, deepest first.
            let mut dirs: Vec<PathBuf> = Vec::new();
            for path in &written {
                let _ = std::fs::remove_file(path);
                let mut cur = path.parent().map(Path::to_path_buf);
                while let Some(d) = cur {
                    if d == target {
                        dirs.push(d);
                        break;
                    }
                    cur = d.parent().map(Path::to_path_buf);
                }
            }
            dirs.sort();
            dirs.dedup();
            dirs.reverse();
            for d in dirs {
                let _ = std::fs::remove_dir(&d);
            }
            Err(e)
        }
    }
}

/// Persist a just-used import token like the Connect dialog does:
/// keychain when remembered, otherwise session-only.
fn remember_import_token(app: &mut FluentEditorApp) {
    app.github.persist_token_field(&KeyringStore);
    app.github.refresh_keychain_cache();
}

impl FluentEditorApp {
    /// Poll the background job channel (called once per frame).
    pub fn github_poll(&mut self, ctx: &Context) {
        let Some(job) = &self.github.job else {
            return;
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        let event = match job.rx.try_recv() {
            Ok(event) => event,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.github.job = None;
                self.github
                    .fail_sync("GitHub job ended unexpectedly.".into());
                return;
            }
        };
        // Capture the spawn-time context before clearing the job, and
        // drop outcomes whose context no longer matches: applying them
        // to whatever project/form is current now would write files to
        // the wrong root (or persist the wrong token).
        let finished = self.github.job.as_ref().unwrap();
        let captured_root = finished.root.clone();
        let captured_generation = finished.generation;
        let captured_form_key = finished.form_key.clone();
        let captured_import_parent = finished.import_parent.clone();
        let captured_token = finished.token.clone();
        self.github.job = None;
        let stale_project = captured_generation != self.github.generation
            || captured_root != self.github.project_root;
        match event {
            JobEvent::Connect(Ok(info)) => {
                if stale_project || captured_form_key != self.github.form_key() {
                    self.github.connect_error = Some(
                        "Validation finished for a previous project or form and was discarded; \
                         re-validate before saving."
                            .into(),
                    );
                } else {
                    // A validated token is credentials for future
                    // sessions too — store the token this job actually
                    // used (captured at spawn), not whatever is typed
                    // into the field right now.
                    if let Some(token) = &captured_token {
                        self.github.persist_token_value(token, &KeyringStore);
                        if self.github.token.trim() == token.trim() {
                            self.github.token.clear();
                        }
                        self.github.refresh_keychain_cache();
                    }
                    self.github.source_choice = Some(info.source_locale.clone());
                    self.github.connect_validated_key = captured_form_key;
                    self.github.connect_info = Some(info);
                    self.github.connect_error = None;
                }
            }
            JobEvent::Connect(Err(message)) => {
                if !stale_project {
                    self.github.connect_info = None;
                    self.github.connect_error = Some(message);
                }
            }
            JobEvent::Preview(Ok(preview)) => {
                if stale_project {
                    self.github.fail_sync(
                        "Preview finished for a previous project and was discarded.".into(),
                    );
                } else {
                    apply_preview_result(&mut self.github, preview);
                }
            }
            JobEvent::Preview(Err(message)) => {
                if !stale_project {
                    self.github.fail_sync(message);
                }
            }
            JobEvent::Execute(Ok(outcome)) => {
                if stale_project {
                    self.github.fail_sync(
                        "Sync finished for a previous project. Remote changes were pushed, \
                         but downloads were deliberately not written into the current project; \
                         reopen the original project and sync again."
                            .into(),
                    );
                } else {
                    self.apply_outcome(outcome);
                }
            }
            JobEvent::Execute(Err(message)) => {
                if !stale_project {
                    self.github.fail_sync(message);
                }
            }
            JobEvent::Import(Ok(outcome)) => {
                if stale_project
                    || captured_import_parent != self.github.import_parent
                    || captured_form_key != self.github.form_key()
                {
                    self.github.connect_error = Some(
                        "Import finished for a previous destination or form and was discarded; \
                         nothing was written."
                            .into(),
                    );
                } else {
                    self.apply_import(outcome);
                }
            }
            JobEvent::Import(Err(message)) => {
                if !stale_project {
                    self.github.connect_error = Some(message);
                }
            }
        }
    }

    fn apply_import(&mut self, outcome: ImportOutcome) {
        let Some(parent) = self.github.import_parent.clone() else {
            self.github.set_notice(
                "Import finished but no destination is selected.".into(),
                true,
            );
            return;
        };
        let target = import_target(&parent, &outcome.config.repo);
        if let Err(e) = write_import(&target, &outcome) {
            self.github.connect_error = Some(e);
            return;
        }
        remember_import_token(self);
        self.github.show_import = false;
        if self.is_dirty() {
            // Opening the import would discard unsaved edits without
            // confirmation (open_path has no dirty guard of its own).
            let count = outcome.files.len();
            self.github.set_notice(
                format!(
                    "Imported {count} catalogs to {} — not opened because the current project has unsaved changes. Open it manually when ready.",
                    target.display()
                ),
                true,
            );
            return;
        }
        let count = outcome.files.len();
        let source = outcome.source_locale.clone();
        let label = format!("{}/{}", outcome.config.owner, outcome.config.repo);
        self.open_path(&target);
        match self.project.as_mut() {
            Some(project) => {
                if project.source_locale() != source {
                    let _ = project.set_source_locale(&source);
                }
                self.github
                    .set_notice(format!("Imported {count} catalogs from {label}."), false);
            }
            None => {
                let detail = self.error.clone().unwrap_or_default();
                self.github.set_notice(
                    format!(
                        "Files were imported to {} but the project failed to open: {detail}",
                        target.display()
                    ),
                    true,
                );
            }
        }
    }

    fn start_import(&mut self, ctx: &Context) {
        let config = match self.github.import_config() {
            Ok(c) => c,
            Err(e) => {
                self.github.connect_error = Some(e);
                return;
            }
        };
        if self.github.form_key() != self.github.connect_validated_key {
            self.github.connect_error = Some(
                "Validate & discover first, so the destination matches the repository.".into(),
            );
            return;
        }
        let Some(parent) = self.github.import_parent.clone() else {
            self.github.connect_error =
                Some("Choose a destination folder for the imported project.".into());
            return;
        };
        if let Err(e) = destination_usable(&import_target(&parent, &config.repo)) {
            self.github.connect_error = Some(e);
            return;
        }
        let Some(token) = self.github.resolved_token() else {
            self.github.connect_error =
                Some("Paste a GitHub token first (or set FLUENT_EDITOR_GITHUB_TOKEN).".into());
            return;
        };
        self.github.connect_error = None;
        let started = self.github.spawn(
            "Importing catalogs from GitHub…",
            JobKind::Import,
            ctx,
            Some(token.clone()),
            move || {
                let transport = HttpTransport::new(Some(token.clone()));
                JobEvent::Import(
                    import_catalogs(&transport, &config)
                        .map_err(|e| fluent_editor::github::auth::redact(&e.to_string(), &token)),
                )
            },
        );
        if !started {
            self.github.connect_error = Some("A GitHub operation is already running.".into());
        }
    }

    fn apply_outcome(&mut self, outcome: SyncOutcome) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        if self.is_dirty() && !outcome.downloads.is_empty() {
            self.github.fail_sync(
                "Downloads are ready but the project changed while syncing; files were not written. Sync again."
                    .into(),
            );
            return;
        }
        let root = project.root().to_path_buf();

        // Preflight BEFORE writing anything: every destination must be
        // contained in the root and still match the snapshot taken when
        // the sync started. An external edit landing during the long
        // network operation must not be clobbered by a download.
        for download in &outcome.downloads {
            let path = root.join(&download.local_rel);
            if let Err(e) = fluent_editor::project::ensure_contained(&root, &path) {
                self.github.fail_sync(format!(
                    "Refusing to write {}: {e}. Nothing was written; sync again after checking the project layout.",
                    path.display()
                ));
                return;
            }
            let exists = std::fs::symlink_metadata(&path).is_ok();
            let unchanged = match self.github.download_expected.get(&download.repo_path) {
                Some(Some(expected_hash)) => {
                    exists
                        && std::fs::read_to_string(&path)
                            .map(|t| fluent_editor::catalog::hash_text(&t) == *expected_hash)
                            .unwrap_or(false)
                }
                Some(None) => !exists,
                None => true, // no snapshot recorded (defensive; start_execute always records)
            };
            if !unchanged {
                self.github.fail_sync(format!(
                    "{} changed on disk during sync; nothing was written. Reload the project and sync again.",
                    path.display()
                ));
                return;
            }
        }

        let mut write_error: Option<String> = None;
        for download in &outcome.downloads {
            let path = root.join(&download.local_rel);
            let result = match &download.text {
                Some(text) => fluent_editor::project::atomic_write_under_root(&root, &path, text)
                    .map_err(|e| e.to_string()),
                None => match std::fs::remove_file(&path) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e.to_string()),
                },
            };
            if let Err(e) = result {
                write_error = Some(format!("could not write {}: {}", path.display(), e));
                break;
            }
        }
        if let Some(error) = write_error {
            self.github.fail_sync(format!(
                "Sync pushed, but writing downloads failed: {error}. Sync again to finish."
            ));
            return;
        }

        // Persist the (possibly updated) connection config layout only
        // after the downloads it describes are safely on disk.
        let config_warning =
            fluent_editor::github::config::save_config(&root, &outcome.preview.config)
                .err()
                .map(|e| e.to_string());
        self.github.config = Some(outcome.preview.config.clone());

        // Advance local state only after downloads are on disk.
        let mut state = fluent_editor::github::state::load_state(&root);
        state.branches.insert(
            outcome.preview.branch.clone(),
            fluent_editor::github::state::BranchState {
                last_synced_commit: outcome.new_head.clone(),
                files: outcome.new_files.clone(),
            },
        );
        if let Err(e) = fluent_editor::github::state::save_state(&root, &state) {
            self.github.fail_sync(format!(
                "Synced, but local sync state could not be saved ({e}). Reload the project; the next sync will re-check."
            ));
            return;
        }

        let mut summary = format!(
            "Synced: {} uploaded, {} downloaded.",
            outcome.uploaded.len(),
            outcome.downloads.len()
        );
        let pr_url = outcome.pr.as_ref().map(|pr| {
            summary.push_str(&format!(" PR #{} opened.", pr.number));
            pr.html_url.clone()
        });
        self.github.preview = Some(outcome.preview);
        self.github.sync_error = None;
        self.github.show_sync = false;
        if !outcome.downloads.is_empty() {
            // Reloading re-reads the project and resets GitHub UI
            // state (including the notice) — restore the result
            // afterwards so a successful sync is never silent.
            self.reload_now();
        }
        if let Some(warning) = config_warning {
            summary.push_str(&format!(
                " Connection settings could not be saved locally: {warning}"
            ));
        }
        self.github.set_notice(summary, false);
        self.github.pr_url = pr_url;
    }

    fn github_request(&self) -> Result<SyncRequest, String> {
        let config = self
            .github
            .config
            .clone()
            .ok_or_else(|| "Not connected to GitHub yet.".to_string())?;
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| "No project is open.".to_string())?;
        let local_files = project.local_sync_files().map_err(|e| e.to_string())?;
        let locale = match &config.branch_mode {
            BranchMode::PerLocale { .. } => self.target_locale.clone(),
            BranchMode::Shared { .. } => None,
        };
        Ok(SyncRequest {
            config,
            locale,
            local_files,
            local_locales_root_rel: project.locales_root_rel_to_root(),
            local_single_locale: project.is_single_locale_project(),
            state: fluent_editor::github::state::load_state(project.root()),
        })
    }

    fn start_connect(&mut self, ctx: &Context) {
        let config = match self.github.form_config() {
            Ok(c) => c,
            Err(e) => {
                self.github.connect_error = Some(e);
                return;
            }
        };
        let Some(token) = self.github.resolved_token() else {
            self.github.connect_error =
                Some("Paste a GitHub token first (or set FLUENT_EDITOR_GITHUB_TOKEN).".into());
            return;
        };
        self.github.connect_error = None;
        let started = self.github.spawn(
            "Validating and discovering…",
            JobKind::Connect,
            ctx,
            Some(token.clone()),
            move || {
                let transport = HttpTransport::new(Some(token.clone()));
                JobEvent::Connect(
                    validate_and_discover(&transport, &config)
                        .map_err(|e| fluent_editor::github::auth::redact(&e.to_string(), &token)),
                )
            },
        );
        if !started {
            self.github.connect_error = Some("A GitHub operation is already running.".into());
        }
    }

    fn start_preview(&mut self, ctx: &Context) {
        if self.project_dirty_for_sync() {
            self.github
                .fail_sync("Save all files first, then refresh the preview.".into());
            return;
        }
        let request = match self.github_request() {
            Ok(r) => r,
            Err(e) => {
                self.github.fail_sync(e);
                return;
            }
        };
        let Some(token) = self.github.resolved_token() else {
            self.fail_no_token();
            return;
        };
        self.github.sync_error = None;
        self.github.sync_needs_token = false;
        let started = self.github.spawn(
            "Fetching preview from GitHub…",
            JobKind::Preview,
            ctx,
            Some(token.clone()),
            move || {
                let transport = HttpTransport::new(Some(token.clone()));
                JobEvent::Preview(
                    preview_sync(&transport, &request)
                        .map_err(|e| fluent_editor::github::auth::redact(&e.to_string(), &token)),
                )
            },
        );
        if !started {
            self.github
                .fail_sync("A GitHub operation is already running.".into());
        }
    }

    fn start_execute(&mut self, ctx: &Context) {
        if self.project_dirty_for_sync() {
            self.github
                .fail_sync("Save all files first, then sync.".into());
            return;
        }
        let fingerprint = match self.github.preview.as_ref() {
            Some(p) => p.fingerprint.clone(),
            None => {
                self.github
                    .fail_sync("Refresh the preview before syncing.".into());
                return;
            }
        };
        let request = match self.github_request() {
            Ok(r) => r,
            Err(e) => {
                self.github.fail_sync(e);
                return;
            }
        };
        let Some(token) = self.github.resolved_token() else {
            self.fail_no_token();
            return;
        };
        let message = self.github.commit_message.clone();
        // The commit message is pushed to the remote branch/PR verbatim;
        // a token pasted into it by mistake would become public history.
        if message_looks_like_token(&message, &token) {
            self.github.fail_sync(
                "The commit message looks like it contains a token; remove it before syncing."
                    .into(),
            );
            return;
        }
        // Snapshot of on-disk hashes for preflight re-verification when
        // the outcome lands (keyed by repo path; downloads/merges with
        // no local counterpart record "absent").
        {
            let mut expected: BTreeMap<String, Option<u64>> = BTreeMap::new();
            if let Some(preview) = &self.github.preview {
                for file in &request.local_files {
                    if let Some(repo_path) =
                        preview.layout.repo_path_for_local_rel(&file.relative_path)
                    {
                        expected.insert(
                            repo_path,
                            Some(fluent_editor::catalog::hash_text(&file.text)),
                        );
                    }
                }
                for repo_path in preview.downloads.iter().chain(preview.merges.iter()) {
                    expected.entry(repo_path.clone()).or_insert(None);
                }
            }
            self.github.download_expected = expected;
        }
        let open_pr = self.github.open_pr;
        let draft = self.github.draft_pr;
        self.github.sync_error = None;
        self.github.sync_needs_token = false;
        let started = self.github.spawn(
            "Syncing with GitHub…",
            JobKind::Execute,
            ctx,
            Some(token.clone()),
            move || {
                let transport = HttpTransport::new(Some(token.clone()));
                JobEvent::Execute(
                    execute_sync(&transport, &request, &fingerprint, &message, open_pr, draft)
                        .map_err(|e| fluent_editor::github::auth::redact(&e.to_string(), &token)),
                )
            },
        );
        if !started {
            self.github
                .fail_sync("A GitHub operation is already running.".into());
        }
    }

    /// Missing-token failure with a one-click path to Connect…
    /// from inside the Sync dialog.
    fn fail_no_token(&mut self) {
        self.github.sync_needs_token = true;
        self.github
            .fail_sync("No GitHub token available. Open Connect… to add one.".into());
    }

    fn project_dirty_for_sync(&self) -> bool {
        self.is_dirty()
            || self.project.as_ref().is_some_and(|p| p.metadata_dirty())
            || self
                .drafts
                .as_ref()
                .is_some_and(|d| d.syntax_error.is_some())
            || self.editing_table_cell.is_some()
    }

    pub fn open_connect(&mut self) {
        self.github.refresh_keychain_cache();
        if let Some(config) = &self.github.config {
            self.github.owner = config.owner.clone();
            self.github.repo = config.repo.clone();
            self.github.directory = config.directory.clone().unwrap_or_default();
            self.github.base_branch = config.base_branch.clone().unwrap_or_default();
            self.github.branch_mode_idx = match &config.branch_mode {
                BranchMode::Shared { branch } => {
                    self.github.shared_branch = branch.clone();
                    0
                }
                BranchMode::PerLocale { prefix } => {
                    self.github.per_locale_prefix = prefix.clone();
                    1
                }
            };
            self.github.target_mode_idx = match config.target_mode {
                TargetMode::Auto => 0,
                TargetMode::Direct => 1,
                TargetMode::Fork => 2,
            };
            self.github.source_choice = config.source_locale.clone();
        }
        self.github.token.clear();
        self.github.connect_error = None;
        self.github.show_connect = true;
        self.github.show_sync = false;
        self.github.show_import = false;
    }

    /// Open the "Open from GitHub" import dialog (welcome screen).
    /// Works with no project open: fields start blank unless a
    /// connection was already made in this session.
    pub fn open_import(&mut self) {
        self.github.refresh_keychain_cache();
        if self.github.config.is_none() && self.github.owner.is_empty() {
            self.github.connect_info = None;
            self.github.connect_error = None;
            self.github.connect_validated_key.clear();
        }
        self.github.show_import = true;
        self.github.show_connect = false;
        self.github.show_sync = false;
    }

    pub fn open_sync(&mut self, ctx: &Context) {
        self.github.sync_error = None;
        self.github.sync_needs_token = false;
        self.github.show_sync = true;
        self.github.show_connect = false;
        self.github.show_import = false;
        if self.github.preview.is_none() && self.github.job.is_none() {
            self.start_preview(ctx);
        }
    }

    pub fn github_dialogs(&mut self, ctx: &Context) {
        self.connect_dialog(ctx);
        self.sync_dialog(ctx);
        self.import_dialog(ctx);
    }

    /// Signed-in/policy line plus the source-language picker,
    /// shared by the Connect and Import dialogs.
    fn discovered_summary(&mut self, ui: &mut egui::Ui) {
        let Some(info) = self.github.connect_info.clone() else {
            return;
        };
        ui.add_space(6.0);
        ui.label(semi(
            format!(
                "Signed in as {}; {} — {}",
                info.login,
                info.target_kind.label(),
                info.policy.describe()
            ),
            12.5,
            INK,
        ));
        if info.discovered.locales.len() > 1 {
            ui.horizontal(|ui| {
                field_label(ui, "Source language");
                let current = self
                    .github
                    .source_choice
                    .clone()
                    .unwrap_or_else(|| info.source_locale.clone());
                styled_combo("gh_source_locale", &current, 160.0).show_ui(ui, |ui| {
                    for locale in &info.discovered.locales {
                        if ui.selectable_label(locale == &current, locale).clicked() {
                            self.github.source_choice = Some(locale.clone());
                        }
                    }
                });
            });
        } else if let Some(locale) = info.discovered.locales.first() {
            ui.label(text(format!("Source language: {locale}"), 12.0, MUTED));
            self.github.source_choice = Some(locale.clone());
        }
        ui.label(text(
            format!(
                "Directory: {} · locales at {}",
                if info.discovered.directory.is_empty() {
                    "(repo root)"
                } else {
                    &info.discovered.directory
                },
                if info.discovered.locales_root_rel.is_empty() {
                    "(project root)"
                } else {
                    &info.discovered.locales_root_rel
                }
            ),
            12.0,
            MUTED,
        ));
    }

    fn connect_dialog(&mut self, ctx: &Context) {
        if !self.github.show_connect {
            return;
        }
        let mut open = true;
        let mut validate = false;
        let mut save = false;
        let mut disconnect = false;
        dialog_window("Connect to GitHub")
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.horizontal(|ui| {
                    field_label(ui, "Owner");
                    ui.add(text_input(&mut self.github.owner).desired_width(150.0));
                    field_label(ui, "Repo");
                    ui.add(text_input(&mut self.github.repo).desired_width(150.0));
                });
                ui.horizontal(|ui| {
                    field_label(ui, "Directory (blank = auto)");
                    ui.add(
                        text_input(&mut self.github.directory)
                            .hint_text("e.g. apps/web")
                            .desired_width(220.0),
                    );
                });
                ui.horizontal(|ui| {
                    field_label(ui, "Base branch (blank = default)");
                    ui.add(
                        text_input(&mut self.github.base_branch)
                            .hint_text("main")
                            .desired_width(120.0),
                    );
                });
                ui.horizontal(|ui| {
                    field_label(ui, "Branch");
                    styled_combo(
                        "gh_branch_mode",
                        if self.github.branch_mode_idx == 1 {
                            "Per language"
                        } else {
                            "Shared"
                        },
                        170.0,
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.github.branch_mode_idx, 0, "Shared branch");
                        ui.selectable_value(
                            &mut self.github.branch_mode_idx,
                            1,
                            "Per-language branches",
                        );
                    });
                    let field = if self.github.branch_mode_idx == 1 {
                        &mut self.github.per_locale_prefix
                    } else {
                        &mut self.github.shared_branch
                    };
                    ui.add(text_input(field).desired_width(180.0));
                });
                ui.horizontal(|ui| {
                    field_label(ui, "Push to");
                    styled_combo(
                        "gh_target_mode",
                        [
                            "Auto-detect",
                            "Upstream (maintainer)",
                            "My fork (contributor)",
                        ][self.github.target_mode_idx as usize],
                        210.0,
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.github.target_mode_idx, 0, "Auto-detect");
                        ui.selectable_value(
                            &mut self.github.target_mode_idx,
                            1,
                            "Upstream branch (maintainer)",
                        );
                        ui.selectable_value(
                            &mut self.github.target_mode_idx,
                            2,
                            "My fork (contributor)",
                        );
                    });
                });
                ui.add_space(4.0);
                muted_label(
                    ui,
                    "Needs Contents + Pull requests read/write for this repo.",
                );
                ui.horizontal(|ui| {
                    ui.add(
                        password_input(&mut self.github.token)
                            .hint_text("github_pat_…")
                            .desired_width(280.0),
                    );
                    if ui.add(ghost_button("Create token ↗", ACCENT)).clicked() {
                        open_external_url(ctx, TOKEN_URL);
                    }
                });
                ui.checkbox(&mut self.github.remember_token, "Remember in OS keychain");
                if self.github.token.trim().is_empty() {
                    let source = credential_source_label(
                        &self.github.token,
                        self.github.session_token.is_some(),
                        self.github.keychain_has_token,
                    );
                    if source != "nowhere yet" {
                        muted_label(ui, format!("Using token from {source}."));
                    }
                }
                self.discovered_summary(ui);
                if let Some(error) = &self.github.connect_error {
                    error_label(ui, error.clone());
                }
                if let Some(job) = &self.github.job {
                    job_row(ui, &job.label.clone());
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let busy = self.github.job.is_some();
                    if ui
                        .add_enabled(!busy, secondary_button("Validate & discover"))
                        .clicked()
                    {
                        validate = true;
                    }
                    if ui
                        .add_enabled(!busy, primary_button("Save connection"))
                        .clicked()
                    {
                        save = true;
                    }
                    // Offer disconnect whenever a token exists anywhere,
                    // not only with a saved config — otherwise a token
                    // stored by validation alone can never be removed
                    // from the UI. Busy-gated: a running job keeps its
                    // cloned token regardless.
                    let has_token = self.github.config.is_some()
                        || self.github.keychain_has_token
                        || self.github.session_token.is_some()
                        || !self.github.token.trim().is_empty();
                    if has_token
                        && ui
                            .add_enabled(!busy, danger_button("Disconnect token"))
                            .clicked()
                    {
                        disconnect = true;
                    }
                });
            });
        if !open {
            self.github.show_connect = false;
        }
        if disconnect {
            self.github.session_token = None;
            self.github.token.clear();
            match KeyringStore.delete() {
                Ok(()) => {
                    self.github.refresh_keychain_cache();
                    self.github
                        .set_notice("GitHub token removed.".into(), false);
                }
                Err(e) => {
                    self.github.refresh_keychain_cache();
                    self.github.connect_error = Some(format!(
                        "Session token cleared, but the OS keychain copy could not be deleted: {e}"
                    ));
                }
            }
        }
        if validate {
            self.start_connect(ctx);
        }
        if save {
            self.save_connection();
        }
    }

    fn save_connection(&mut self) {
        let mut config = match self.github.form_config() {
            Ok(c) => c,
            Err(e) => {
                self.github.connect_error = Some(e);
                return;
            }
        };
        if let Some(source) = &self.github.source_choice
            && self.github.form_key() == self.github.connect_validated_key
        {
            config.source_locale = Some(source.clone());
        }
        let Some(project) = self.project.as_ref() else {
            self.github.connect_error = Some("Open a project first.".into());
            return;
        };
        let root = project.root().to_path_buf();
        if let Err(e) = fluent_editor::github::config::save_config(&root, &config) {
            self.github.connect_error = Some(e.to_string());
            return;
        }
        // Token handling: keychain when remembered, else session-only.
        if !self.github.token.trim().is_empty() {
            if self.github.remember_token {
                match KeyringStore.set(self.github.token.trim()) {
                    Ok(()) => self.github.session_token = None,
                    Err(e) => {
                        self.github.connect_error = Some(format!(
                            "Config saved, but the token could not be stored: {e}"
                        ));
                        self.github.config = Some(config);
                        self.github.show_connect = false;
                        return;
                    }
                }
            } else {
                self.github.session_token = Some(self.github.token.trim().to_string());
            }
            self.github.token.clear();
        }
        self.github.refresh_keychain_cache();
        self.github.config = Some(config);
        self.github.sync_needs_token = false;
        self.github.preview = None;
        self.github.connect_error = None;
        self.github.show_connect = false;
        self.github
            .set_notice("GitHub connection saved.".into(), false);
    }

    fn import_dialog(&mut self, ctx: &Context) {
        if !self.github.show_import {
            return;
        }
        let mut open = true;
        let mut validate = false;
        let mut import = false;
        let mut pick_destination = false;
        dialog_window("Open from GitHub")
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                muted_label(ui, "Creates a local folder with just this repo's catalogs.");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    field_label(ui, "Owner");
                    ui.add(text_input(&mut self.github.owner).desired_width(150.0));
                    field_label(ui, "Repo");
                    ui.add(text_input(&mut self.github.repo).desired_width(150.0));
                });
                ui.horizontal(|ui| {
                    field_label(ui, "Directory (blank = auto)");
                    ui.add(
                        text_input(&mut self.github.directory)
                            .hint_text("e.g. apps/web")
                            .desired_width(220.0),
                    );
                });
                ui.horizontal(|ui| {
                    field_label(ui, "Base branch (blank = default)");
                    ui.add(
                        text_input(&mut self.github.base_branch)
                            .hint_text("main")
                            .desired_width(120.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.add(
                        password_input(&mut self.github.token)
                            .hint_text("github_pat_…")
                            .desired_width(280.0),
                    );
                    if ui.add(ghost_button("Create token ↗", ACCENT)).clicked() {
                        open_external_url(ctx, TOKEN_URL);
                    }
                });
                ui.checkbox(&mut self.github.remember_token, "Remember in OS keychain");
                if self.github.token.trim().is_empty() {
                    let source = credential_source_label(
                        &self.github.token,
                        self.github.session_token.is_some(),
                        self.github.keychain_has_token,
                    );
                    if source != "nowhere yet" {
                        muted_label(ui, format!("Using token from {source}."));
                    }
                }
                self.discovered_summary(ui);
                ui.add_space(6.0);
                let (_, repo_name) = parse_owner_repo(&self.github.owner, &self.github.repo);
                ui.horizontal(|ui| {
                    match &self.github.import_parent {
                        Some(parent) if !repo_name.is_empty() => {
                            ui.label(text(
                                format!(
                                    "Import into: {}",
                                    import_target(parent, &repo_name).display()
                                ),
                                12.0,
                                MUTED,
                            ));
                        }
                        Some(parent) => {
                            ui.label(text(
                                format!("Import under: {}", parent.display()),
                                12.0,
                                MUTED,
                            ));
                        }
                        None => {
                            ui.label(text("No destination folder chosen yet.", 12.0, MUTED));
                        }
                    }
                    if ui.add(secondary_button("Choose folder…")).clicked() {
                        pick_destination = true;
                    }
                });
                if let Some(error) = &self.github.connect_error {
                    error_label(ui, error.clone());
                }
                if let Some(job) = &self.github.job {
                    job_row(ui, &job.label.clone());
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let busy = self.github.job.is_some();
                    let validated = self.github.form_key() == self.github.connect_validated_key
                        && self.github.connect_info.is_some();
                    if ui
                        .add_enabled(!busy, secondary_button("Validate & discover"))
                        .clicked()
                    {
                        validate = true;
                    }
                    if ui
                        .add_enabled(
                            !busy && validated && self.github.import_parent.is_some(),
                            primary_button("Import catalogs"),
                        )
                        .clicked()
                    {
                        import = true;
                    }
                });
            });
        if !open {
            self.github.show_import = false;
        }
        if pick_destination
            && let Some(parent) = rfd::FileDialog::new()
                .set_title("Choose a folder; the project is created inside it")
                .pick_folder()
        {
            self.github.import_parent = Some(parent);
        }
        if validate {
            self.start_connect(ctx);
        }
        if import {
            self.start_import(ctx);
        }
    }

    fn sync_dialog(&mut self, ctx: &Context) {
        if !self.github.show_sync {
            return;
        }
        let mut open = true;
        let mut refresh = false;
        let mut execute = false;
        let mut open_connect = false;
        dialog_window("GitHub sync")
            .resizable(true)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_min_width(460.0);
                ui.set_max_width(560.0);
                if let Some(error) = &self.github.sync_error {
                    error_label(ui, error.clone());
                    if self.github.sync_needs_token
                        && ui.add(secondary_button("Open Connect…")).clicked()
                    {
                        open_connect = true;
                    }
                    ui.add_space(4.0);
                }
                let Some(preview) = self.github.preview.clone() else {
                    if let Some(job) = &self.github.job {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(text(job.label.clone(), 12.5, MUTED));
                        });
                    } else if self.project_dirty_for_sync() {
                        error_label(ui, "Save all files first, then refresh the preview.");
                    } else {
                        ui.label(text("No preview yet.", 12.5, MUTED));
                        if ui.add(primary_button("Refresh preview")).clicked() {
                            refresh = true;
                        }
                    }
                    return;
                };
                ui.label(semi(
                    format!(
                        "{}/{} → {}",
                        preview.target.upstream_owner,
                        preview.target.upstream_repo,
                        preview.target.kind.label()
                    ),
                    13.0,
                    INK,
                ));
                ui.label(text(
                    format!(
                        "Branch: {} · Base: {}",
                        preview.branch,
                        preview
                            .config
                            .base_branch
                            .as_deref()
                            .unwrap_or("(default branch)")
                    ),
                    12.5,
                    INK,
                ));
                ui.label(text(preview.policy.describe(), 12.0, MUTED));
                if self.project_dirty_for_sync() {
                    error_label(ui, "Save all files first, then sync.");
                }
                ui.add_space(4.0);
                if preview.uploads.is_empty()
                    && preview.downloads.is_empty()
                    && preview.merges.is_empty()
                    && preview.deletions.is_empty()
                    && preview.conflicts.is_empty()
                {
                    ui.label(semi("Already up to date — no files to publish.", 12.5, INK));
                }
                preview_group(ui, "Upload", &preview.uploads);
                preview_group(ui, "Download", &preview.downloads);
                preview_group(ui, "Clean merges", &preview.merges);
                preview_group(ui, "Deletions", &preview.deletions);
                ui.label(text(
                    format!("Unchanged: {}", preview.unchanged),
                    12.0,
                    MUTED,
                ));
                if !preview.other_locale_changes.is_empty() {
                    ui.label(text(
                        format!(
                            "{} file(s) in other languages are not part of this sync.",
                            preview.other_locale_changes.len()
                        ),
                        12.0,
                        MUTED,
                    ));
                }
                for warning in &preview.skipped {
                    ui.label(text(warning.clone(), 12.0, MUTED));
                }
                if !preview.conflicts.is_empty() {
                    ui.add_space(4.0);
                    error_label(
                        ui,
                        format!("{} conflict(s) — sync is blocked:", preview.conflicts.len()),
                    );
                    egui::ScrollArea::vertical()
                        .id_salt("sync-conflicts")
                        .max_height(160.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for conflict in &preview.conflicts {
                                let where_ = match (&conflict.entry_key, &conflict.part) {
                                    (Some(key), Some(part)) => format!(" {key} ({part})"),
                                    (Some(key), None) => format!(" {key}"),
                                    _ => String::new(),
                                };
                                error_label(
                                    ui,
                                    format!(
                                        "{} — {}{}",
                                        conflict.repo_path, where_, conflict.message
                                    ),
                                );
                            }
                        });
                }
                if let Some(rate) = &preview.rate_limit {
                    muted_label(ui, format!("API requests left: {}", rate.remaining));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    field_label(ui, "Commit message");
                    ui.add(text_input(&mut self.github.commit_message).desired_width(320.0));
                });
                let base = preview.config.base_branch.clone().unwrap_or_default();
                if preview.branch != base {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.github.open_pr, "Open pull request");
                        if self.github.open_pr {
                            ui.checkbox(&mut self.github.draft_pr, "Draft");
                        }
                    });
                }
                if let Some(job) = &self.github.job {
                    job_row(ui, &job.label.clone());
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let busy = self.github.job.is_some();
                    let can_execute =
                        !busy && preview.conflicts.is_empty() && !self.project_dirty_for_sync();
                    if ui
                        .add_enabled(!busy, secondary_button("Refresh preview"))
                        .clicked()
                    {
                        refresh = true;
                    }
                    if ui
                        .add_enabled(can_execute, primary_button("Sync now"))
                        .clicked()
                    {
                        execute = true;
                    }
                });
            });
        if !open {
            self.github.show_sync = false;
        }
        if open_connect {
            self.open_connect();
        }
        if refresh {
            self.start_preview(ctx);
        }
        if execute {
            self.start_execute(ctx);
        }
    }
}

fn credential_source_label(
    form_token: &str,
    has_session: bool,
    keychain_has: bool,
) -> &'static str {
    // Mirrors resolve_token precedence: env → typed/session → keychain.
    if fluent_editor::github::auth::env_token().is_some() {
        "environment variable"
    } else if !form_token.trim().is_empty() {
        "the field above"
    } else if has_session {
        "session only (this app run)"
    } else if keychain_has {
        "OS keychain"
    } else {
        "nowhere yet"
    }
}

fn preview_group(ui: &mut egui::Ui, title: &str, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    ui.label(semi(format!("{title} ({})", paths.len()), 12.5, INK));
    // Complete list in a scroll area: truncating the preview to 8 paths
    // hid approvals uploads/deletions in large syncs behind the count.
    egui::ScrollArea::vertical()
        .id_salt(format!("preview-{title}"))
        .max_height(120.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for path in paths {
                muted_label(ui, path.clone());
            }
        });
}

// Keep TargetKind referenced for label-only call sites in tests/docs.
#[allow(dead_code)]
fn _target_kind_label(kind: TargetKind) -> &'static str {
    kind.label()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluent_editor::github::discover::DiscoveredLayout;
    use fluent_editor::github::manifest::blob_sha1;
    use fluent_editor::github::policy::{PolicySource, SharedPolicy};
    use fluent_editor::github::sync::ImportedFile;
    use fluent_editor::project::Project;
    use std::collections::BTreeMap;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "fluent-editor-import-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn destination_rules_protect_existing_folders() {
        let root = temp_root("dest");
        let missing = root.join("new-proj");
        assert!(destination_usable(&missing).is_ok());
        std::fs::create_dir_all(&missing).unwrap();
        assert!(destination_usable(&missing).is_ok(), "empty dir is usable");
        std::fs::write(missing.join("keep.txt"), "x").unwrap();
        assert!(destination_usable(&missing).is_err(), "non-empty refused");
        let file = root.join("a-file");
        std::fs::write(&file, "x").unwrap();
        assert!(destination_usable(&file).is_err());
        assert_eq!(import_target(&root, "my-repo"), root.join("my-repo"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_import_creates_an_openable_project() {
        let root = temp_root("write");
        let target = root.join("app");
        let mut config = RemoteConfig::new("acme", "app");
        config.locales_root_rel = Some("locales".into());
        config.source_locale = Some("fr".into());
        let files = vec![
            ImportedFile {
                repo_path: "locales/en-US/app.ftl".into(),
                local_rel: PathBuf::from("locales/en-US/app.ftl"),
                text: "hello = Hello\n".into(),
            },
            ImportedFile {
                repo_path: "locales/fr/app.ftl".into(),
                local_rel: PathBuf::from("locales/fr/app.ftl"),
                text: "hello = Bonjour\n".into(),
            },
        ];
        let blob_shas: BTreeMap<String, String> = files
            .iter()
            .map(|f| (f.repo_path.clone(), blob_sha1(f.text.as_bytes())))
            .collect();
        let outcome = ImportOutcome {
            config: config.clone(),
            discovered: DiscoveredLayout {
                directory: String::new(),
                locales_root_rel: "locales".into(),
                single_locale: false,
                locales: vec!["en-US".into(), "fr".into()],
                catalogs: vec!["app.ftl".into()],
                source_suggestion: "en-US".into(),
            },
            source_locale: "fr".into(),
            policy: SharedPolicy {
                shared_metadata: false,
                source: PolicySource::DefaultLocal,
            },
            files,
            base_head: "abc123".into(),
            blob_shas,
        };
        write_import(&target, &outcome).unwrap();
        // The imported folder opens as a normal project, the local
        // GitHub config/state were written, and no token is stored.
        let project = Project::open(&target).unwrap();
        assert_eq!(project.locale_codes(), vec!["en-US", "fr"]);
        assert_eq!(project.progress("fr", None).percent(), 100);
        let loaded = fluent_editor::github::config::load_config(&target).unwrap();
        assert_eq!(loaded.owner, "acme");
        assert_eq!(loaded.source_locale.as_deref(), Some("fr"));
        let state = fluent_editor::github::state::load_state(&target);
        assert_eq!(
            state
                .branch("fluent-editor/translations")
                .unwrap()
                .last_synced_commit,
            "abc123"
        );
        // A second import into the same (now non-empty) folder refuses.
        assert!(write_import(&target, &outcome).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validated_token_persists_to_keychain_or_session() {
        use fluent_editor::github::auth::MemoryStore;
        let store = MemoryStore::new();
        let mut remembered = GithubUiState::new();
        remembered.token = "  tok-123  ".into();
        remembered.remember_token = true;
        remembered.persist_token_field(&store);
        assert!(
            remembered.token.is_empty(),
            "field is cleared after storing"
        );
        assert_eq!(store.get().as_deref(), Some("tok-123"));
        assert_eq!(remembered.session_token, None);

        let session_only = MemoryStore::new();
        let mut session = GithubUiState::new();
        session.token = "tok-xyz".into();
        session.remember_token = false;
        session.persist_token_field(&session_only);
        assert_eq!(session_only.get(), None);
        assert_eq!(session.session_token.as_deref(), Some("tok-xyz"));
    }

    #[test]
    fn spawn_while_busy_is_reported_not_silently_dropped() {
        let mut state = GithubUiState::new();
        let ctx = Context::default();
        let started = state.spawn("first job", JobKind::Preview, &ctx, None, || {
            JobEvent::Preview(Err("x".into()))
        });
        assert!(started);
        let second = state.spawn("second job", JobKind::Preview, &ctx, None, || {
            JobEvent::Preview(Err("y".into()))
        });
        assert!(!second, "busy spawn must be observable to the caller");
        assert_eq!(state.job.as_ref().unwrap().label, "first job");
    }

    #[test]
    fn external_urls_must_be_plain_https() {
        assert!(is_safe_http_url(TOKEN_URL));
        assert!(is_safe_http_url("https://github.com/acme/app/pull/3"));
        assert!(!is_safe_http_url("http://github.com/acme/app"));
        assert!(!is_safe_http_url("https://github.com/a b"));
        assert!(!is_safe_http_url("javascript:alert(1)"));
        assert!(!is_safe_http_url("file:///etc/passwd"));
        assert!(!is_safe_http_url("https://github.com.evil.example/phish"));
        assert!(!is_safe_http_url("https://github.com@evil.example/phish"));
        assert!(!message_looks_like_token(
            "Translations: update fr",
            "tok123"
        ));
        assert!(message_looks_like_token("release tok123 now", "tok123"));
        assert!(message_looks_like_token(
            "oops github_pat_11ABCDEFG0",
            "tok123"
        ));
    }

    #[test]
    fn preview_result_preserves_edited_commit_message_and_clears_error() {
        use fluent_editor::github::config::ResolvedLayout;
        use fluent_editor::github::sync::{ResolvedTarget, TargetKind};
        let mut state = GithubUiState::new();
        state.commit_message = "my custom message".into();
        state.sync_error = Some("boom".into());
        let preview = SyncPreview {
            config: RemoteConfig::new("acme", "app"),
            layout: ResolvedLayout {
                directory: String::new(),
                locales_root_rel: "locales".into(),
                single_locale: false,
            },
            discovered: DiscoveredLayout {
                directory: String::new(),
                locales_root_rel: "locales".into(),
                single_locale: false,
                locales: vec!["en-US".into(), "fr".into()],
                catalogs: vec!["app.ftl".into()],
                source_suggestion: "en-US".into(),
            },
            source_locale: "en-US".into(),
            policy: SharedPolicy {
                shared_metadata: false,
                source: PolicySource::DefaultLocal,
            },
            target: ResolvedTarget {
                upstream_owner: "acme".into(),
                upstream_repo: "app".into(),
                target_owner: "acme".into(),
                target_repo: "app".into(),
                kind: TargetKind::Direct,
                username: "maira".into(),
                permission: Some("write".into()),
            },
            branch: "fluent-editor/translations".into(),
            branch_existed: true,
            uploads: vec!["locales/fr/app.ftl".into()],
            downloads: Vec::new(),
            merges: Vec::new(),
            deletions: Vec::new(),
            unchanged: 1,
            conflicts: Vec::new(),
            skipped: Vec::new(),
            other_locale_changes: Vec::new(),
            suggested_message: "Translations: update fr".into(),
            fingerprint: "fp".into(),
            rate_limit: None,
        };
        apply_preview_result(&mut state, preview);
        assert_eq!(state.commit_message, "my custom message");
        assert!(state.sync_error.is_none());
        assert!(state.preview.is_some());
    }
}
