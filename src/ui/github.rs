//! GitHub connection/sync UI (feature `github` only).
//!
//! Two dialogs (Connect, Sync) plus sidebar state. All network work
//! runs on a single worker thread feeding `JobEvent`s through a
//! channel; the UI thread only polls events, writes downloaded
//! files, and reloads the project.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use eframe::egui::{self, Context, RichText, TextEdit};

use fluent_editor::github::auth::{CredentialSource, CredentialStore, KeyringStore, resolve_token};
use fluent_editor::github::client::HttpTransport;
use fluent_editor::github::config::{BranchMode, RemoteConfig, TargetMode, normalize_repo_dir};
use fluent_editor::github::sync::{
    ConnectInfo, ImportOutcome, SyncOutcome, SyncPreview, SyncRequest, TargetKind, execute_sync,
    import_catalogs, preview_sync, validate_and_discover,
};
use fluent_editor::project::atomic_write;

use super::app::FluentEditorApp;
use super::theme::{ACCENT, INK, MISSING, MUTED, semi, text};

struct Job {
    rx: Receiver<JobEvent>,
    label: String,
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
    commit_message: String,
    open_pr: bool,
    draft_pr: bool,
    // Shared.
    job: Option<Job>,
    session_token: Option<String>,
    notice: Option<String>,
    notice_error: bool,
    pr_url: Option<String>,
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
            commit_message: String::new(),
            open_pr: true,
            draft_pr: false,
            job: None,
            session_token: None,
            notice: None,
            notice_error: false,
            pr_url: None,
        }
    }

    pub fn load_for_project(&mut self, root: &Path) {
        self.config = fluent_editor::github::config::load_config(root);
        self.preview = None;
        self.sync_error = None;
        self.connect_info = None;
        self.connect_error = None;
        self.notice = None;
        self.pr_url = None;
        self.show_connect = false;
        self.show_sync = false;
        self.show_import = false;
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
    fn spawn<F>(&mut self, label: &str, ctx: &Context, work: F) -> bool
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

/// Only plain https URLs may be handed to the OS opener.
fn is_safe_http_url(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() > "https://".len()
        && !url.chars().any(|c| c.is_whitespace() || (c as u32) < 0x20)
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
    let created = !target.exists();
    let write = || -> Result<(), String> {
        for file in &outcome.files {
            atomic_write(&target.join(&file.local_rel), &file.text)
                .map_err(|e| format!("{}: {e}", file.repo_path))?;
        }
        fluent_editor::github::config::save_config(target, &outcome.config)
            .map_err(|e| e.to_string())?;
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
        fluent_editor::github::state::save_state(target, &state).map_err(|e| e.to_string())
    };
    match write() {
        Ok(()) => Ok(()),
        Err(e) => {
            if created {
                let _ = std::fs::remove_dir_all(target);
            }
            Err(e)
        }
    }
}

/// Persist a just-used import token like the Connect dialog does:
/// keychain when remembered, otherwise session-only.
fn remember_import_token(app: &mut FluentEditorApp) {
    let token = app.github.token.trim().to_string();
    if token.is_empty() {
        return;
    }
    if app.github.remember_token && KeyringStore.set(&token).is_ok() {
        app.github.session_token = None;
    } else {
        app.github.session_token = Some(token);
    }
    app.github.token.clear();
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
        self.github.job = None;
        match event {
            JobEvent::Connect(Ok(info)) => {
                self.github.source_choice = Some(info.source_locale.clone());
                self.github.connect_validated_key = self.github.form_key();
                self.github.connect_info = Some(info);
                self.github.connect_error = None;
            }
            JobEvent::Connect(Err(message)) => {
                self.github.connect_info = None;
                self.github.connect_error = Some(message);
            }
            JobEvent::Preview(Ok(preview)) => {
                apply_preview_result(&mut self.github, preview);
            }
            JobEvent::Preview(Err(message)) => {
                self.github.fail_sync(message);
            }
            JobEvent::Execute(Ok(outcome)) => self.apply_outcome(outcome),
            JobEvent::Execute(Err(message)) => {
                self.github.fail_sync(message);
            }
            JobEvent::Import(Ok(outcome)) => self.apply_import(outcome),
            JobEvent::Import(Err(message)) => {
                self.github.connect_error = Some(message);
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
        let started = self
            .github
            .spawn("Importing catalogs from GitHub…", ctx, move || {
                let transport = HttpTransport::new(Some(token.clone()));
                JobEvent::Import(
                    import_catalogs(&transport, &config)
                        .map_err(|e| fluent_editor::github::auth::redact(&e.to_string(), &token)),
                )
            });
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
        // Persist the (possibly updated) connection config layout.
        let _ = fluent_editor::github::config::save_config(&root, &outcome.preview.config);
        self.github.config = Some(outcome.preview.config.clone());

        let mut write_error: Option<String> = None;
        for download in &outcome.downloads {
            let path = root.join(&download.local_rel);
            let result = match &download.text {
                Some(text) => atomic_write(&path, text).map_err(|e| e.to_string()),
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

        // Advance local state only after downloads are on disk.
        let mut state = fluent_editor::github::state::load_state(&root);
        state.branches.insert(
            outcome.preview.branch.clone(),
            fluent_editor::github::state::BranchState {
                last_synced_commit: outcome.new_head.clone(),
                files: outcome.new_files.clone(),
            },
        );
        let _ = fluent_editor::github::state::save_state(&root, &state);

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
        let started = self
            .github
            .spawn("Validating and discovering…", ctx, move || {
                let transport = HttpTransport::new(Some(token.clone()));
                JobEvent::Connect(
                    validate_and_discover(&transport, &config)
                        .map_err(|e| fluent_editor::github::auth::redact(&e.to_string(), &token)),
                )
            });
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
            self.github
                .fail_sync("No GitHub token available. Open Connect… to add one.".into());
            return;
        };
        self.github.sync_error = None;
        let started = self
            .github
            .spawn("Fetching preview from GitHub…", ctx, move || {
                let transport = HttpTransport::new(Some(token.clone()));
                JobEvent::Preview(
                    preview_sync(&transport, &request)
                        .map_err(|e| fluent_editor::github::auth::redact(&e.to_string(), &token)),
                )
            });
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
            self.github
                .fail_sync("No GitHub token available. Open Connect… to add one.".into());
            return;
        };
        let message = self.github.commit_message.clone();
        let open_pr = self.github.open_pr;
        let draft = self.github.draft_pr;
        self.github.sync_error = None;
        let started = self.github.spawn("Syncing with GitHub…", ctx, move || {
            let transport = HttpTransport::new(Some(token.clone()));
            JobEvent::Execute(
                execute_sync(&transport, &request, &fingerprint, &message, open_pr, draft)
                    .map_err(|e| fluent_editor::github::auth::redact(&e.to_string(), &token)),
            )
        });
        if !started {
            self.github
                .fail_sync("A GitHub operation is already running.".into());
        }
    }

    fn project_dirty_for_sync(&self) -> bool {
        self.is_dirty()
            || self.project.as_ref().is_some_and(|p| p.metadata_dirty())
            || self
                .drafts
                .as_ref()
                .is_some_and(|d| d.syntax_error.is_some())
    }

    pub fn open_connect(&mut self) {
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
                ui.label("Source language");
                let current = self
                    .github
                    .source_choice
                    .clone()
                    .unwrap_or_else(|| info.source_locale.clone());
                egui::ComboBox::from_id_salt("gh_source_locale")
                    .selected_text(current.clone())
                    .show_ui(ui, |ui| {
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
        egui::Window::new("Connect to GitHub")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(
                    "Repository (owner/name or a github.com URL). The catalog layout \
                     and source language are detected from the repository; both can \
                     be overridden below.",
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Owner");
                    ui.add(TextEdit::singleline(&mut self.github.owner).desired_width(150.0));
                    ui.label("Repo");
                    ui.add(TextEdit::singleline(&mut self.github.repo).desired_width(150.0));
                });
                ui.horizontal(|ui| {
                    ui.label("Directory in repo (blank = auto-detect)");
                    ui.add(
                        TextEdit::singleline(&mut self.github.directory)
                            .hint_text("e.g. apps/web — blank to auto-detect")
                            .desired_width(performance_width(ui)),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Base branch (blank = repository default)");
                    ui.add(
                        TextEdit::singleline(&mut self.github.base_branch)
                            .hint_text("main")
                            .desired_width(120.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Branch");
                    egui::ComboBox::from_id_salt("gh_branch_mode")
                        .selected_text(if self.github.branch_mode_idx == 1 {
                            "Per language"
                        } else {
                            "Shared"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.github.branch_mode_idx,
                                0,
                                "Shared branch",
                            );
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
                    ui.add(TextEdit::singleline(field).desired_width(180.0));
                });
                ui.horizontal(|ui| {
                    ui.label("Push to");
                    egui::ComboBox::from_id_salt("gh_target_mode")
                        .selected_text(
                            [
                                "Auto-detect",
                                "Upstream (maintainer)",
                                "My fork (contributor)",
                            ][self.github.target_mode_idx as usize],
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
                ui.label(
                    "Fine-grained token with Contents and Pull requests read/write \
                     for this repository. Stored in your OS keychain; never in the project.",
                );
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.github.token)
                            .password(true)
                            .hint_text("github_pat_…")
                            .desired_width(280.0),
                    );
                    if ui.button("Create token ↗").clicked() {
                        open_external_url(ctx, TOKEN_URL);
                    }
                });
                ui.checkbox(
                    &mut self.github.remember_token,
                    "Remember token in OS keychain (otherwise this session only)",
                );
                if self.github.token.trim().is_empty() {
                    let source = credential_source_label(&self.github.token);
                    if source != "nowhere yet" {
                        ui.label(text(format!("Using token from {source}."), 11.5, MUTED));
                    }
                }
                self.discovered_summary(ui);
                if let Some(error) = &self.github.connect_error {
                    ui.label(RichText::new(error.clone()).color(MISSING).size(12.0));
                }
                if let Some(job) = &self.github.job {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text(job.label.clone(), 12.0, MUTED));
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let busy = self.github.job.is_some();
                    if ui
                        .add_enabled(!busy, egui::Button::new("Validate & discover").small())
                        .clicked()
                    {
                        validate = true;
                    }
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new("Save connection").small().fill(ACCENT),
                        )
                        .clicked()
                    {
                        save = true;
                    }
                    if ui.add(egui::Button::new("Cancel").small()).clicked() {
                        self.github.show_connect = false;
                    }
                    if self.github.config.is_some()
                        && ui
                            .add(egui::Button::new("Disconnect token").small())
                            .clicked()
                    {
                        disconnect = true;
                    }
                });
                let _ = CredentialSource::None;
            });
        if !open {
            self.github.show_connect = false;
        }
        if disconnect {
            let _ = KeyringStore.delete();
            self.github.session_token = None;
            self.github.token.clear();
            self.github
                .set_notice("GitHub token removed.".into(), false);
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
        self.github.config = Some(config);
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
        egui::Window::new("Open from GitHub")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(
                    "Import the Fluent catalogs of a repository into a new local \
                     folder. Only catalogs are downloaded — the rest of the \
                     repository stays on GitHub, and nothing is pushed.",
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Owner");
                    ui.add(TextEdit::singleline(&mut self.github.owner).desired_width(150.0));
                    ui.label("Repo");
                    ui.add(TextEdit::singleline(&mut self.github.repo).desired_width(150.0));
                });
                ui.horizontal(|ui| {
                    ui.label("Directory in repo (blank = auto-detect)");
                    ui.add(
                        TextEdit::singleline(&mut self.github.directory)
                            .hint_text("e.g. apps/web — blank to auto-detect")
                            .desired_width(performance_width(ui)),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Base branch (blank = repository default)");
                    ui.add(
                        TextEdit::singleline(&mut self.github.base_branch)
                            .hint_text("main")
                            .desired_width(120.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.github.token)
                            .password(true)
                            .hint_text("github_pat_…")
                            .desired_width(280.0),
                    );
                    if ui.button("Create token ↗").clicked() {
                        open_external_url(ctx, TOKEN_URL);
                    }
                });
                ui.checkbox(
                    &mut self.github.remember_token,
                    "Remember token in OS keychain (otherwise this session only)",
                );
                if self.github.token.trim().is_empty() {
                    let source = credential_source_label(&self.github.token);
                    if source != "nowhere yet" {
                        ui.label(text(format!("Using token from {source}."), 11.5, MUTED));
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
                    if ui
                        .add(egui::Button::new("Choose folder…").small())
                        .clicked()
                    {
                        pick_destination = true;
                    }
                });
                if let Some(error) = &self.github.connect_error {
                    ui.label(RichText::new(error.clone()).color(MISSING).size(12.0));
                }
                if let Some(job) = &self.github.job {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text(job.label.clone(), 12.0, MUTED));
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let busy = self.github.job.is_some();
                    let validated = self.github.form_key() == self.github.connect_validated_key
                        && self.github.connect_info.is_some();
                    if ui
                        .add_enabled(!busy, egui::Button::new("Validate & discover").small())
                        .clicked()
                    {
                        validate = true;
                    }
                    if ui
                        .add_enabled(
                            !busy && validated && self.github.import_parent.is_some(),
                            egui::Button::new("Import catalogs").small().fill(ACCENT),
                        )
                        .clicked()
                    {
                        import = true;
                    }
                    if ui.add(egui::Button::new("Cancel").small()).clicked() {
                        self.github.show_import = false;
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
        egui::Window::new("GitHub sync")
            .collapsible(false)
            .resizable(true)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_min_width(460.0);
                ui.set_max_width(560.0);
                if let Some(error) = &self.github.sync_error {
                    ui.label(RichText::new(error.clone()).color(MISSING).size(12.5));
                    ui.add_space(4.0);
                }
                let Some(preview) = self.github.preview.clone() else {
                    if let Some(job) = &self.github.job {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(text(job.label.clone(), 12.5, MUTED));
                        });
                    } else if self.project_dirty_for_sync() {
                        ui.label(text(
                            "Save all files first, then refresh the preview.",
                            12.5,
                            MUTED,
                        ));
                    } else {
                        ui.label(text("No preview yet.", 12.5, MUTED));
                        if ui
                            .add(egui::Button::new("Refresh preview").small().fill(ACCENT))
                            .clicked()
                        {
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
                    ui.label(
                        RichText::new("Save all files first, then sync.")
                            .color(MISSING)
                            .size(12.0),
                    );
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
                    ui.label(
                        RichText::new(format!(
                            "{} conflict(s) — sync is blocked:",
                            preview.conflicts.len()
                        ))
                        .color(MISSING)
                        .size(12.5),
                    );
                    for conflict in preview.conflicts.iter().take(12) {
                        let where_ = match (&conflict.entry_key, &conflict.part) {
                            (Some(key), Some(part)) => format!(" {key} ({part})"),
                            (Some(key), None) => format!(" {key}"),
                            _ => String::new(),
                        };
                        ui.label(text(
                            format!("{} — {}{}", conflict.repo_path, where_, conflict.message),
                            12.0,
                            MISSING,
                        ));
                    }
                    if preview.conflicts.len() > 12 {
                        ui.label(text(
                            format!("…and {} more.", preview.conflicts.len() - 12),
                            12.0,
                            MISSING,
                        ));
                    }
                }
                if let Some(rate) = &preview.rate_limit {
                    ui.label(text(
                        format!(
                            "GitHub API requests remaining this hour: {}",
                            rate.remaining
                        ),
                        11.5,
                        MUTED,
                    ));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Commit message");
                    ui.add(
                        TextEdit::singleline(&mut self.github.commit_message).desired_width(320.0),
                    );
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
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text(job.label.clone(), 12.0, MUTED));
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let busy = self.github.job.is_some();
                    let can_execute =
                        !busy && preview.conflicts.is_empty() && !self.project_dirty_for_sync();
                    if ui
                        .add_enabled(!busy, egui::Button::new("Refresh preview").small())
                        .clicked()
                    {
                        refresh = true;
                    }
                    if ui
                        .add_enabled(
                            can_execute,
                            egui::Button::new("Sync now").small().fill(ACCENT),
                        )
                        .clicked()
                    {
                        execute = true;
                    }
                    if ui.add(egui::Button::new("Close").small()).clicked() {
                        self.github.show_sync = false;
                    }
                });
            });
        if !open {
            self.github.show_sync = false;
        }
        if refresh {
            self.start_preview(ctx);
        }
        if execute {
            self.start_execute(ctx);
        }
    }
}

fn credential_source_label(form_token: &str) -> &'static str {
    if fluent_editor::github::auth::env_token().is_some() {
        "environment variable"
    } else if !form_token.trim().is_empty() {
        "the field above"
    } else if KeyringStore.get().is_some() {
        "OS keychain"
    } else {
        "nowhere yet"
    }
}

fn performance_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() - 190.0).clamp(120.0, 240.0)
}

fn preview_group(ui: &mut egui::Ui, title: &str, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    ui.label(semi(format!("{title} ({})", paths.len()), 12.5, INK));
    for path in paths.iter().take(8) {
        ui.label(text(path.clone(), 12.0, MUTED));
    }
    if paths.len() > 8 {
        ui.label(text(format!("…and {} more", paths.len() - 8), 12.0, MUTED));
    }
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
    fn spawn_while_busy_is_reported_not_silently_dropped() {
        let mut state = GithubUiState::new();
        let ctx = Context::default();
        let started = state.spawn("first job", &ctx, || JobEvent::Preview(Err("x".into())));
        assert!(started);
        let second = state.spawn("second job", &ctx, || JobEvent::Preview(Err("y".into())));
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
