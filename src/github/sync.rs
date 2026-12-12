//! Sync orchestration: resolve target (direct vs fork), discover
//! layout and policy, classify, merge, commit, open PR.
//!
//! [`preview_sync`] performs all reads and returns the plan for
//! the Sync dialog. [`execute_sync`] recomputes the plan, refuses
//! to run if it no longer matches the previewed fingerprint, then
//! stages downloads and pushes one commit. The caller applies
//! downloads to disk (via `atomic_write`) and reloads the project.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::client::{CompareInfo, GitHubTransport, PrInfo, RateLimit, RepoInfo, TreeEntryInput};
use super::config::{BranchMode, RemoteConfig, ResolvedLayout, TargetMode};
use super::discover::{self, DiscoveredLayout};
use super::manifest::{self, Manifest, RemoteEntry, blob_sha1};
use super::merge::{self, MergeConflict};
use super::plan::{self, PlanKind};
use super::policy::{self, SharedPolicy};
use super::{GithubError, GithubResult, invalid};
use crate::project::LocalSyncFile;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TargetKind {
    Direct,
    Fork,
}

impl TargetKind {
    pub fn label(self) -> &'static str {
        match self {
            TargetKind::Direct => "maintainer (direct branch)",
            TargetKind::Fork => "contributor (fork)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedTarget {
    pub upstream_owner: String,
    pub upstream_repo: String,
    pub target_owner: String,
    pub target_repo: String,
    pub kind: TargetKind,
    pub username: String,
    pub permission: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SyncRequest {
    pub config: RemoteConfig,
    /// Locale being synced (required for per-language mode).
    pub locale: Option<String>,
    pub local_files: Vec<LocalSyncFile>,
    /// Local layout hint from the open project.
    pub local_locales_root_rel: String,
    pub local_single_locale: bool,
    /// Previously synced state (distinguishes local deletions from
    /// never-downloaded files).
    pub state: super::state::SyncState,
}

/// Everything the Sync dialog renders. Lists contain repo paths.
#[derive(Clone, Debug)]
pub struct SyncPreview {
    pub config: RemoteConfig,
    pub layout: ResolvedLayout,
    pub discovered: DiscoveredLayout,
    pub source_locale: String,
    pub policy: SharedPolicy,
    pub target: ResolvedTarget,
    pub branch: String,
    pub branch_existed: bool,
    pub uploads: Vec<String>,
    pub downloads: Vec<String>,
    pub merges: Vec<String>,
    pub deletions: Vec<String>,
    pub unchanged: usize,
    pub conflicts: Vec<MergeConflict>,
    pub skipped: Vec<String>,
    pub other_locale_changes: Vec<String>,
    pub suggested_message: String,
    pub fingerprint: String,
    pub rate_limit: Option<RateLimit>,
}

#[derive(Clone, Debug)]
pub struct DownloadedFile {
    pub repo_path: String,
    pub local_rel: PathBuf,
    /// `None` = delete the local file (merged-away approvals).
    pub text: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SyncOutcome {
    pub preview: SyncPreview,
    pub downloads: Vec<DownloadedFile>,
    pub uploaded: Vec<String>,
    pub commit_sha: Option<String>,
    pub pr: Option<PrInfo>,
    /// Branch state to persist after the caller writes downloads.
    pub new_head: String,
    pub new_files: BTreeMap<String, String>,
}

/// Result of the Connect dialog's validate-and-discover step.
#[derive(Clone, Debug)]
pub struct ConnectInfo {
    pub login: String,
    pub permission: Option<String>,
    pub target_kind: TargetKind,
    pub default_branch: String,
    pub discovered: DiscoveredLayout,
    pub source_locale: String,
    pub policy: SharedPolicy,
}

struct InternalPlan {
    preview: SyncPreview,
    config: RemoteConfig,
    layout: ResolvedLayout,
    target: ResolvedTarget,
    branch: String,
    base_branch: String,
    base_head: String,
    target_head: Option<String>,
    behind_only: bool,
    /// repo_path -> text to upload (merged results included).
    uploads: BTreeMap<String, String>,
    deletions: Vec<String>,
    /// repo_path -> blob sha on the remote target branch.
    remote_manifest: Manifest,
    policy: SharedPolicy,
}

fn sha256_check(sha: &str, what: &str) -> GithubResult<()> {
    if sha.len() == 64 && sha.chars().all(|c| c.is_ascii_hexdigit()) {
        Err(GithubError::Unsupported(format!(
            "{what} uses SHA-256 object ids; only SHA-1 repositories are supported"
        )))
    } else {
        Ok(())
    }
}

/// Fetch all entries of a commit tree, walking subtrees when the
/// recursive listing is truncated.
/// Budgets for tree walking: depth alone does not bound a crafted or
/// pathological tree (breadth × requests is the exhaustion vector).
const MAX_TREE_ENTRIES: usize = 500_000;
const MAX_TREE_REQUESTS: usize = 10_000;
/// Total-bytes budget for one import/download staging pass.
const MAX_TRANSFER_BYTES: u64 = 256 * 1024 * 1024;

struct TreeBudget {
    entries: usize,
    requests: usize,
}

fn fetch_tree_entries<T: GitHubTransport>(
    transport: &T,
    owner: &str,
    repo: &str,
    commit_sha: &str,
) -> GithubResult<Vec<RemoteEntry>> {
    let info = transport.get_tree(owner, repo, commit_sha, true)?;
    if !info.truncated {
        if info.entries.len() > MAX_TREE_ENTRIES {
            return Err(GithubError::Unsupported(
                "repository tree exceeds the entry budget".into(),
            ));
        }
        return Ok(info.entries);
    }
    let root_tree = transport.get_commit_tree(owner, repo, commit_sha)?;
    let mut out = Vec::new();
    let mut budget = TreeBudget {
        entries: 0,
        requests: 0,
    };
    walk_tree(
        transport,
        owner,
        repo,
        &root_tree,
        "",
        &mut out,
        0,
        &mut budget,
    )?;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn walk_tree<T: GitHubTransport>(
    transport: &T,
    owner: &str,
    repo: &str,
    tree_sha: &str,
    prefix: &str,
    out: &mut Vec<RemoteEntry>,
    depth: usize,
    budget: &mut TreeBudget,
) -> GithubResult<()> {
    if depth > 32 {
        return Err(GithubError::Unsupported(
            "repository tree is nested too deeply".into(),
        ));
    }
    budget.requests += 1;
    if budget.requests > MAX_TREE_REQUESTS || budget.entries > MAX_TREE_ENTRIES {
        return Err(GithubError::Unsupported(
            "repository tree exceeds the traversal budget".into(),
        ));
    }
    let info = transport.get_tree(owner, repo, tree_sha, false)?;
    for entry in info.entries {
        let path = if prefix.is_empty() {
            entry.path.clone()
        } else {
            format!("{prefix}/{}", entry.path)
        };
        if entry.kind == "tree" {
            walk_tree(
                transport,
                owner,
                repo,
                &entry.sha,
                &path,
                out,
                depth + 1,
                budget,
            )?;
        } else {
            budget.entries += 1;
            if budget.entries > MAX_TREE_ENTRIES {
                return Err(GithubError::Unsupported(
                    "repository tree exceeds the entry budget".into(),
                ));
            }
            out.push(RemoteEntry { path, ..entry });
        }
    }
    Ok(())
}

fn fetch_text<T: GitHubTransport>(
    transport: &T,
    owner: &str,
    repo: &str,
    entry: &RemoteEntry,
) -> GithubResult<String> {
    let bytes = transport.get_blob_bytes(owner, repo, &entry.sha)?;
    // The manifest size check trusts the tree's size field; enforce the
    // same cap on the bytes actually received.
    if bytes.len() as u64 > manifest::MAX_FILE_BYTES {
        return Err(GithubError::Integrity(format!(
            "{}: remote file exceeds the {}-byte sync limit",
            entry.path,
            manifest::MAX_FILE_BYTES
        )));
    }
    if blob_sha1(&bytes) != entry.sha {
        return Err(GithubError::Integrity(format!(
            "{}: downloaded content does not match its blob SHA",
            entry.path
        )));
    }
    String::from_utf8(bytes).map_err(|_| {
        GithubError::Integrity(format!("{}: remote file is not valid UTF-8", entry.path))
    })
}

fn branch_not_found(owner: &str, repo: &str, branch: &str) -> GithubError {
    GithubError::NotFound {
        endpoint: format!("GET /repos/{owner}/{repo}/git/ref/heads/{branch}"),
        required: "Contents: Read".into(),
        message: format!("branch {branch} not found (empty repository?)"),
    }
}

/// Validate credentials and discover the remote layout (Connect).
pub fn validate_and_discover<T: GitHubTransport>(
    transport: &T,
    config: &RemoteConfig,
) -> GithubResult<ConnectInfo> {
    config.validate()?;
    let user = transport.get_user()?;
    let upstream = get_upstream_repo(transport, config)?;
    // Direct-vs-fork comes from the repo object's `permissions`
    // block (already fetched above) — never from the collaborators
    // endpoint, whose failure must not block Connect/Sync.
    let target_kind = decide_target_kind(config.target_mode, &upstream);
    let permission = upstream.permission_label();
    let base_branch = config
        .base_branch
        .clone()
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| upstream.default_branch.clone());
    if base_branch.is_empty() {
        return Err(GithubError::Unsupported(
            "repository has no default branch".into(),
        ));
    }
    // The base may come from the server-returned default branch; never
    // interpolate an unvalidated name into ref/compare URLs.
    super::config::validate_branch_name(&base_branch)?;
    let base_head = transport
        .get_ref_sha(&config.owner, &config.repo, &base_branch)?
        .ok_or_else(|| branch_not_found(&config.owner, &config.repo, &base_branch))?;
    sha256_check(&base_head, "repository")?;
    let entries = fetch_tree_entries(transport, &config.owner, &config.repo, &base_head)?;
    let discovered = discover::discover(
        &entries,
        config.directory.as_deref(),
        config.locales_root_rel.as_deref(),
    )?;
    let source_locale =
        discover::resolve_source_locale(config.source_locale.as_deref(), &discovered)?;
    let policy = detect_policy(
        transport,
        &config.owner,
        &config.repo,
        &entries,
        &discovered.directory,
    )?;
    Ok(ConnectInfo {
        login: user.login,
        permission,
        target_kind,
        default_branch: upstream.default_branch,
        discovered,
        source_locale,
        policy,
    })
}

/// One catalog (or shared approvals file) fetched for import.
#[derive(Clone, Debug)]
pub struct ImportedFile {
    pub repo_path: String,
    /// Path relative to the new local project root.
    pub local_rel: PathBuf,
    pub text: String,
}

/// Result of importing a repository's catalogs into a fresh local
/// workspace ("Open from GitHub"). Read-only: nothing is created
/// or pushed in the repository.
#[derive(Clone, Debug)]
pub struct ImportOutcome {
    /// Effective config with discovered layout/source applied;
    /// persist locally as `.fluent-editor/github.json`.
    pub config: RemoteConfig,
    pub discovered: DiscoveredLayout,
    pub source_locale: String,
    pub policy: SharedPolicy,
    pub files: Vec<ImportedFile>,
    /// Base branch head the files were imported from.
    pub base_head: String,
    /// repo path -> blob SHA, for the initial local sync state.
    pub blob_shas: BTreeMap<String, String>,
}

/// Import just the Fluent catalogs under the (possibly
/// auto-discovered) directory of `config` from its base branch.
/// Approval JSON is included only when the repository's
/// shared-metadata policy enables it (§4 of the docs).
pub fn import_catalogs<T: GitHubTransport>(
    transport: &T,
    config: &RemoteConfig,
) -> GithubResult<ImportOutcome> {
    config.validate()?;
    let upstream = get_upstream_repo(transport, config)?;
    let base_branch = config
        .base_branch
        .clone()
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| upstream.default_branch.clone());
    if base_branch.is_empty() {
        return Err(GithubError::Unsupported(
            "repository has no default branch".into(),
        ));
    }
    // The base may come from the server-returned default branch; never
    // interpolate an unvalidated name into ref/compare URLs.
    super::config::validate_branch_name(&base_branch)?;
    let base_head = transport
        .get_ref_sha(&config.owner, &config.repo, &base_branch)?
        .ok_or_else(|| branch_not_found(&config.owner, &config.repo, &base_branch))?;
    sha256_check(&base_head, "repository")?;
    let entries = fetch_tree_entries(transport, &config.owner, &config.repo, &base_head)?;
    let discovered = discover::discover(
        &entries,
        config.directory.as_deref(),
        config.locales_root_rel.as_deref(),
    )?;
    let source_locale =
        discover::resolve_source_locale(config.source_locale.as_deref(), &discovered)?;
    let policy = detect_policy(
        transport,
        &config.owner,
        &config.repo,
        &entries,
        &discovered.directory,
    )?;
    let layout = ResolvedLayout {
        directory: discovered.directory.clone(),
        locales_root_rel: discovered.locales_root_rel.clone(),
        single_locale: discovered.single_locale,
    };
    let (manifest, _warnings) = manifest::build_manifest(&entries, &layout, policy.shared_metadata);

    // Preflight the total transfer size from manifest sizes before
    // staging everything in memory.
    let total_bytes: u64 = manifest.values().map(|e| e.size).sum();
    if total_bytes > MAX_TRANSFER_BYTES {
        return Err(invalid(format!(
            "import would download {total_bytes} bytes, exceeding the {MAX_TRANSFER_BYTES}-byte limit"
        )));
    }

    let mut files = Vec::new();
    let mut blob_shas = BTreeMap::new();
    for (repo_path, entry) in &manifest {
        let text = fetch_text(transport, &config.owner, &config.repo, entry)?;
        let local_rel = layout
            .local_rel_for_repo_path(repo_path)
            .ok_or_else(|| invalid(format!("cannot map {repo_path} to a local path")))?;
        blob_shas.insert(repo_path.clone(), entry.sha.clone());
        files.push(ImportedFile {
            repo_path: repo_path.clone(),
            local_rel,
            text,
        });
    }
    if files.is_empty() {
        return Err(invalid(
            "no Fluent catalogs were found in the selected directory",
        ));
    }

    let mut effective = config.clone();
    effective.apply_layout(&discovered);
    effective.source_locale = Some(source_locale.clone());
    if effective.base_branch.is_none() {
        effective.base_branch = Some(base_branch);
    }

    Ok(ImportOutcome {
        config: effective,
        discovered,
        source_locale,
        policy,
        files,
        base_head,
        blob_shas,
    })
}

fn get_upstream_repo<T: GitHubTransport>(
    transport: &T,
    config: &RemoteConfig,
) -> GithubResult<RepoInfo> {
    transport
        .get_repo(&config.owner, &config.repo)
        .map_err(|e| match e {
            GithubError::NotFound { .. } => GithubError::PermissionDenied {
                status: 404,
                endpoint: format!("GET /repos/{}/{}", config.owner, config.repo),
                required: "Metadata: Read, with this repository selected in the token".into(),
                message: format!(
                    "repository {}/{} was not found, or the token has no access to it (select this repository in the token)",
                    config.owner, config.repo
                ),
            },
            other => other,
        })
}

fn decide_target_kind(mode: TargetMode, upstream: &RepoInfo) -> TargetKind {
    match mode {
        TargetMode::Direct => TargetKind::Direct,
        TargetMode::Fork => TargetKind::Fork,
        TargetMode::Auto => {
            if upstream.can_write() {
                TargetKind::Direct
            } else {
                TargetKind::Fork
            }
        }
    }
}

fn detect_policy<T: GitHubTransport>(
    transport: &T,
    owner: &str,
    repo: &str,
    entries: &[RemoteEntry],
    directory: &str,
) -> GithubResult<SharedPolicy> {
    let mut explicit = None;
    for candidate in policy::policy_candidates(directory) {
        if let Some(entry) = policy::find_entry(entries, &candidate) {
            let text = fetch_text(transport, owner, repo, entry)?;
            // A present-but-unparseable policy file fails closed: it
            // must not silently fall through to the tracked-files
            // heuristic (which a stray approvals file could flip).
            match policy::parse_policy(&text) {
                Some(flag) => explicit = Some(flag),
                None => {
                    return Err(invalid(format!(
                        "malformed shared-metadata policy at {candidate}: \
                         expected a JSON object with a boolean \"shared_metadata\" field"
                    )));
                }
            }
            break;
        }
    }
    Ok(policy::decide(
        explicit,
        policy::has_tracked_approvals(entries, directory),
    ))
}

fn locale_of(layout: &ResolvedLayout, repo_path: &str) -> Option<String> {
    layout.catalog_location(repo_path).map(|(locale, _)| locale)
}

fn approvals_locale_of(layout: &ResolvedLayout, repo_path: &str) -> Option<String> {
    let catalog = repo_path.strip_suffix(crate::metadata::APPROVALS_SUFFIX)?;
    locale_of(layout, &format!("{catalog}.ftl"))
}

fn compute_plan<T: GitHubTransport>(
    transport: &T,
    request: &SyncRequest,
) -> GithubResult<InternalPlan> {
    let config_in = &request.config;
    config_in.validate()?;
    let user = transport.get_user()?;
    let upstream = get_upstream_repo(transport, config_in)?;
    let kind = decide_target_kind(config_in.target_mode, &upstream);

    let (target_owner, target_repo) = match kind {
        TargetKind::Direct => (config_in.owner.clone(), config_in.repo.clone()),
        TargetKind::Fork => {
            let fork = transport.ensure_fork(&config_in.owner, &config_in.repo, &user.login)?;
            (fork.owner, fork.name)
        }
    };
    let target = ResolvedTarget {
        upstream_owner: config_in.owner.clone(),
        upstream_repo: config_in.repo.clone(),
        target_owner: target_owner.clone(),
        target_repo: target_repo.clone(),
        kind,
        username: user.login.clone(),
        permission: upstream.permission_label(),
    };

    let base_branch = config_in
        .base_branch
        .clone()
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| upstream.default_branch.clone());
    if base_branch.is_empty() {
        return Err(GithubError::Unsupported(
            "repository has no default branch".into(),
        ));
    }
    // The base may come from the server-returned default branch; never
    // interpolate an unvalidated name into ref/compare URLs.
    super::config::validate_branch_name(&base_branch)?;
    let base_head = transport
        .get_ref_sha(&config_in.owner, &config_in.repo, &base_branch)?
        .ok_or_else(|| branch_not_found(&config_in.owner, &config_in.repo, &base_branch))?;
    sha256_check(&base_head, "repository")?;

    let sync_locale: Option<String> = match &config_in.branch_mode {
        BranchMode::PerLocale { .. } => {
            let locale = request
                .locale
                .clone()
                .ok_or_else(|| invalid("per-language sync needs a selected language"))?;
            Some(crate::project::validate_locale_code(&locale).map_err(super::invalid)?)
        }
        BranchMode::Shared { .. } => None,
    };
    let branch = config_in.branch_for(sync_locale.as_deref())?;
    // Covers the base-branch-from-repository-default case the config
    // validator cannot see: never push straight to the base branch.
    if branch == base_branch {
        return Err(invalid(format!(
            "sync branch “{branch}” is the base branch; choose a different sync branch"
        )));
    }
    let target_head = transport.get_ref_sha(&target_owner, &target_repo, &branch)?;
    if let Some(head) = &target_head {
        sha256_check(head, "repository")?;
    }
    let branch_existed = target_head.is_some();

    // --- remote manifests -------------------------------------------------
    let base_entries =
        fetch_tree_entries(transport, &config_in.owner, &config_in.repo, &base_head)?;
    let discovered = discover::discover(
        &base_entries,
        config_in.directory.as_deref(),
        config_in.locales_root_rel.as_deref(),
    )?;
    let source_locale =
        discover::resolve_source_locale(config_in.source_locale.as_deref(), &discovered)?;
    let policy = detect_policy(
        transport,
        &config_in.owner,
        &config_in.repo,
        &base_entries,
        &discovered.directory,
    )?;
    let layout = ResolvedLayout {
        directory: discovered.directory.clone(),
        locales_root_rel: discovered.locales_root_rel.clone(),
        single_locale: discovered.single_locale,
    };
    let mut effective_config = config_in.clone();
    effective_config.apply_layout(&discovered);
    effective_config.source_locale = Some(source_locale.clone());
    if effective_config.base_branch.is_none() {
        effective_config.base_branch = Some(base_branch.clone());
    }

    let (merge_base_sha, behind_only) = match &target_head {
        Some(_) => {
            let head_ref = match kind {
                TargetKind::Direct => branch.clone(),
                TargetKind::Fork => format!("{}:{branch}", target.target_owner),
            };
            // Compare is served by the upstream repo for both modes.
            let cmp: CompareInfo =
                transport.compare(&config_in.owner, &config_in.repo, &base_branch, &head_ref)?;
            let behind = cmp.ahead_by == 0 && cmp.behind_by > 0;
            (cmp.merge_base_sha, behind)
        }
        None => (base_head.clone(), false),
    };
    sha256_check(&merge_base_sha, "repository")?;

    let ancestor_entries = if merge_base_sha == base_head {
        base_entries.clone()
    } else {
        fetch_tree_entries(
            transport,
            &config_in.owner,
            &config_in.repo,
            &merge_base_sha,
        )?
    };
    let target_entries = match &target_head {
        Some(head) => fetch_tree_entries(transport, &target_owner, &target_repo, head)?,
        None => base_entries.clone(),
    };

    let (mut base_manifest, base_warnings) =
        manifest::build_manifest(&ancestor_entries, &layout, policy.shared_metadata);
    let (target_manifest, target_warnings) =
        manifest::build_manifest(&target_entries, &layout, policy.shared_metadata);
    let (base_branch_manifest, _) =
        manifest::build_manifest(&base_entries, &layout, policy.shared_metadata);

    // Per-language: source files come from the base branch, the
    // synced locale from its branch; everything else is excluded.
    let is_source_path = |path: &str| -> bool {
        locale_of(&layout, path).as_deref() == Some(source_locale.as_str())
            || approvals_locale_of(&layout, path).as_deref() == Some(source_locale.as_str())
    };
    let in_filter = |path: &str| -> bool {
        match &sync_locale {
            None => true,
            Some(locale) => {
                let file_locale =
                    locale_of(&layout, path).or_else(|| approvals_locale_of(&layout, path));
                file_locale.as_deref() == Some(locale.as_str())
                    || file_locale.as_deref() == Some(source_locale.as_str())
            }
        }
    };
    let filter_map = |m: &Manifest| -> Manifest {
        m.iter()
            .filter(|(p, _)| in_filter(p))
            .map(|(p, e)| (p.clone(), e.clone()))
            .collect()
    };
    base_manifest = filter_map(&base_manifest);
    let mut remote_manifest = filter_map(&target_manifest);
    if sync_locale.is_some() {
        for (path, entry) in &base_branch_manifest {
            let is_source = locale_of(&layout, path).as_deref() == Some(source_locale.as_str())
                || approvals_locale_of(&layout, path).as_deref() == Some(source_locale.as_str());
            if is_source && in_filter(path) {
                remote_manifest.insert(path.clone(), entry.clone());
            }
        }
    }

    // --- local manifest ---------------------------------------------------
    let mut local_texts: BTreeMap<String, String> = BTreeMap::new();
    let mut local_shas: BTreeMap<String, String> = BTreeMap::new();
    let mut other_locale_changes: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    skipped.extend(base_warnings);
    skipped.extend(target_warnings);
    if !layout.single_locale
        && discovered.locales_root_rel != request.local_locales_root_rel
        && !request.local_locales_root_rel.is_empty()
    {
        skipped.push(format!(
            "local layout uses “{}” but the repository uses “{}” — if downloads land in the wrong place, set the directory manually in Connect",
            request.local_locales_root_rel, discovered.locales_root_rel
        ));
    }
    for file in &request.local_files {
        let Some(repo_path) = layout.repo_path_for_local_rel(&file.relative_path) else {
            continue;
        };
        if !layout.in_scope(&repo_path, policy.shared_metadata) {
            continue;
        }
        let sha = blob_sha1(file.text.as_bytes());
        if in_filter(&repo_path) {
            local_shas.insert(repo_path.clone(), sha);
            local_texts.insert(repo_path, file.text.clone());
        } else if base_branch_manifest.get(&repo_path).map(|e| e.sha.as_str()) != Some(sha.as_str())
        {
            other_locale_changes.push(repo_path);
        }
    }

    let previously_synced: BTreeSet<String> = request
        .state
        .branch(&branch)
        .map(|b| b.files.keys().cloned().collect())
        .unwrap_or_default();
    let plans = plan::classify(
        &local_shas,
        &remote_manifest,
        &base_manifest,
        &previously_synced,
    );

    // --- resolve both-changed paths via merge -----------------------------
    let mut uploads: BTreeMap<String, String> = BTreeMap::new();
    let mut deletions: Vec<String> = Vec::new();
    let mut conflicts: Vec<MergeConflict> = Vec::new();
    let mut merged_texts: BTreeMap<String, String> = BTreeMap::new();
    let mut merged_deletions: BTreeSet<String> = BTreeSet::new();

    let is_approvals = |p: &str| p.ends_with(crate::metadata::APPROVALS_SUFFIX);
    for plan in &plans {
        match &plan.kind {
            PlanKind::Upload => {
                if let Some(text) = local_texts.get(&plan.repo_path) {
                    uploads.insert(plan.repo_path.clone(), text.clone());
                }
            }
            PlanKind::DeleteRemote => deletions.push(plan.repo_path.clone()),
            PlanKind::BothChanged => {
                let base_text = match base_manifest.get(&plan.repo_path) {
                    Some(entry) => {
                        match fetch_text(transport, &config_in.owner, &config_in.repo, entry) {
                            Ok(t) => Some(t),
                            Err(e) => {
                                conflicts.push(merge::MergeConflict {
                                    repo_path: plan.repo_path.clone(),
                                    entry_key: None,
                                    part: None,
                                    base: String::new(),
                                    local: String::new(),
                                    remote: String::new(),
                                    message: format!("could not fetch ancestor version: {e}"),
                                });
                                None
                            }
                        }
                    }
                    None => None,
                };
                let local_text = local_texts.get(&plan.repo_path).cloned();
                let remote_text = match remote_manifest.get(&plan.repo_path) {
                    Some(entry) => {
                        // Source files in per-language mode live on the
                        // base branch: their manifest entries come from
                        // upstream, so fetch them there — a fork may not
                        // even have the blob yet.
                        let (owner, repo) =
                            if sync_locale.is_some() && is_source_path(&plan.repo_path) {
                                (config_in.owner.clone(), config_in.repo.clone())
                            } else {
                                (target_owner.clone(), target_repo.clone())
                            };
                        match fetch_text(transport, &owner, &repo, entry) {
                            Ok(t) => Some(t),
                            Err(e) => {
                                conflicts.push(merge::MergeConflict {
                                    repo_path: plan.repo_path.clone(),
                                    entry_key: None,
                                    part: None,
                                    base: String::new(),
                                    local: String::new(),
                                    remote: String::new(),
                                    message: format!("could not fetch remote version: {e}"),
                                });
                                None
                            }
                        }
                    }
                    None => None,
                };
                if is_approvals(&plan.repo_path) {
                    let (locale_name, catalog_rel) = approvals_location(&layout, &plan.repo_path);
                    match merge::merge_approvals(
                        &plan.repo_path,
                        base_text.as_deref(),
                        local_text.as_deref(),
                        remote_text.as_deref(),
                        &locale_name,
                        &catalog_rel,
                        &source_locale,
                    ) {
                        Ok(merged) if merged.is_empty() => {
                            merged_deletions.insert(plan.repo_path.clone());
                        }
                        Ok(merged) => {
                            merged_texts.insert(plan.repo_path.clone(), merged.clone());
                            uploads.insert(plan.repo_path.clone(), merged);
                        }
                        Err(mut cs) => conflicts.append(&mut cs),
                    }
                } else {
                    match merge::merge_ftl(
                        &plan.repo_path,
                        base_text.as_deref().unwrap_or(""),
                        local_text.as_deref().unwrap_or(""),
                        remote_text.as_deref().unwrap_or(""),
                    ) {
                        Ok(merged) => {
                            merged_texts.insert(plan.repo_path.clone(), merged.clone());
                            uploads.insert(plan.repo_path.clone(), merged);
                        }
                        Err(mut cs) => conflicts.append(&mut cs),
                    }
                }
            }
            PlanKind::Conflict(message) => conflicts.push(merge::MergeConflict {
                repo_path: plan.repo_path.clone(),
                entry_key: None,
                part: None,
                base: String::new(),
                local: String::new(),
                remote: String::new(),
                message: message.clone(),
            }),
            PlanKind::Unchanged | PlanKind::Download => {}
        }
    }

    // A merged approvals file that became empty is a remote deletion.
    for path in &merged_deletions {
        if !deletions.contains(path) {
            deletions.push(path.clone());
        }
    }

    let list = |want: &dyn Fn(&PlanKind) -> bool| -> Vec<String> {
        plans
            .iter()
            .filter(|p| want(&p.kind))
            .map(|p| p.repo_path.clone())
            .collect()
    };
    let mut merge_list: Vec<String> = merged_texts.keys().cloned().collect();
    merge_list.extend(merged_deletions.iter().cloned());
    merge_list.sort();
    // The fingerprint binds the preview to the exact execution context:
    // repository/target identity, branch, heads, policy, and source
    // locale — not just the scoped blob contents.
    let identity = format!(
        "{}/{}|{}/{}|{:?}|{}|{}|{}|{}|shared={}|source={}",
        config_in.owner,
        config_in.repo,
        target.target_owner,
        target.target_repo,
        target.kind,
        branch,
        base_branch,
        base_head,
        target_head.as_deref().unwrap_or(""),
        policy.shared_metadata,
        source_locale,
    );
    let fingerprint = fingerprint(
        &plans,
        &local_shas,
        &remote_manifest,
        &base_manifest,
        &identity,
    );

    let changed_locales: BTreeSet<String> = plans
        .iter()
        .filter(|p| p.kind != PlanKind::Unchanged)
        .filter_map(|p| locale_of(&layout, &p.repo_path))
        .collect();
    let suggested_message = match &sync_locale {
        Some(locale) => format!("Translations: update {locale}"),
        None => {
            if changed_locales.is_empty() {
                "Translations: sync".to_string()
            } else {
                format!(
                    "Translations: update {}",
                    changed_locales.into_iter().collect::<Vec<_>>().join(", ")
                )
            }
        }
    };

    let preview = SyncPreview {
        config: effective_config.clone(),
        layout: layout.clone(),
        discovered,
        source_locale: source_locale.clone(),
        policy,
        target: target.clone(),
        branch: branch.clone(),
        branch_existed,
        // Per-language previews must not list source files as uploads
        // (they are pulled from base, never pushed — see execute).
        uploads: uploads
            .keys()
            .filter(|p| !(sync_locale.is_some() && is_source_path(p)))
            .cloned()
            .collect(),
        downloads: list(&|k| matches!(k, PlanKind::Download)),
        merges: merge_list,
        deletions: deletions.clone(),
        unchanged: plans
            .iter()
            .filter(|p| p.kind == PlanKind::Unchanged)
            .count(),
        conflicts,
        skipped,
        other_locale_changes,
        suggested_message,
        fingerprint: fingerprint.clone(),
        rate_limit: transport.rate_limit(),
    };

    // Internal upload set excludes pure upload entries already in
    // `uploads` via local texts; merged texts were inserted above.
    let mut all_uploads = uploads;
    for plan in &plans {
        if plan.kind == PlanKind::Upload
            && let Some(text) = local_texts.get(&plan.repo_path)
        {
            all_uploads.insert(plan.repo_path.clone(), text.clone());
        }
    }

    Ok(InternalPlan {
        preview,
        config: effective_config,
        layout,
        target,
        branch,
        base_branch,
        base_head,
        target_head,
        behind_only,
        uploads: all_uploads,
        deletions,
        remote_manifest,
        policy,
    })
}

/// Repo path -> local project-relative path for downloads. When
/// the opened folder is the locales container itself, the
/// container segment is stripped (the local hint is then empty).
fn to_local_rel(
    layout: &ResolvedLayout,
    request: &SyncRequest,
    repo_path: &str,
) -> Option<PathBuf> {
    let base = layout.local_rel_for_repo_path(repo_path)?;
    if layout.single_locale
        || layout.locales_root_rel.is_empty()
        || request.local_locales_root_rel == layout.locales_root_rel
    {
        return Some(base);
    }
    if request.local_locales_root_rel.is_empty()
        && let Ok(stripped) = base.strip_prefix(&layout.locales_root_rel)
    {
        return Some(stripped.to_path_buf());
    }
    Some(base)
}

fn approvals_location(layout: &ResolvedLayout, repo_path: &str) -> (String, String) {
    let catalog = repo_path
        .strip_suffix(crate::metadata::APPROVALS_SUFFIX)
        .map(|s| format!("{s}.ftl"))
        .unwrap_or_default();
    match layout.catalog_location(&catalog) {
        Some((locale, rel)) => (locale, rel),
        None => (String::new(), catalog),
    }
}

fn fingerprint(
    plans: &[super::plan::FilePlan],
    local: &BTreeMap<String, String>,
    remote: &Manifest,
    base: &Manifest,
    identity: &str,
) -> String {
    let mut parts: Vec<String> = vec![format!("identity|{identity}")];
    parts.extend(
        plans
            .iter()
            .map(|p| {
                format!(
                    "{}|{:?}|{}|{}|{}",
                    p.repo_path,
                    p.kind,
                    local.get(&p.repo_path).map(String::as_str).unwrap_or(""),
                    remote
                        .get(&p.repo_path)
                        .map(|e| e.sha.as_str())
                        .unwrap_or(""),
                    base.get(&p.repo_path).map(|e| e.sha.as_str()).unwrap_or("")
                )
            })
            .collect::<Vec<String>>(),
    );
    parts.sort();
    crate::metadata::stable_hash(&parts.join("\n")).to_string()
}

/// Compute the sync preview (all reads; nothing is written).
pub fn preview_sync<T: GitHubTransport>(
    transport: &T,
    request: &SyncRequest,
) -> GithubResult<SyncPreview> {
    Ok(compute_plan(transport, request)?.preview)
}

/// Execute a previously previewed sync.
pub fn execute_sync<T: GitHubTransport>(
    transport: &T,
    request: &SyncRequest,
    expected_fingerprint: &str,
    commit_message: &str,
    open_pr: bool,
    draft_pr: bool,
) -> GithubResult<SyncOutcome> {
    let plan = compute_plan(transport, request)?;
    if plan.preview.fingerprint != expected_fingerprint {
        return Err(GithubError::HeadMoved(
            "the branch or your files changed since the preview; refresh the preview".to_string(),
        ));
    }
    if !plan.preview.conflicts.is_empty() {
        let first = &plan.preview.conflicts[0];
        return Err(GithubError::Conflict(format!(
            "{}: {}",
            first.repo_path, first.message
        )));
    }

    let cfg = &plan.config;
    let target_owner = plan.target.target_owner.clone();
    let target_repo = plan.target.target_repo.clone();

    // Per-language source files are pulled from upstream, never pushed.
    let is_source_exec = |p: &str| -> bool {
        locale_of(&plan.layout, p).as_deref() == Some(plan.preview.source_locale.as_str())
            || approvals_locale_of(&plan.layout, p).as_deref()
                == Some(plan.preview.source_locale.as_str())
    };
    let per_language_source = |p: &str| request.locale.is_some() && is_source_exec(p);

    // Preflight the staged transfer size before fetching anything.
    let mut transfer_bytes: u64 = 0;
    for repo_path in &plan.preview.downloads {
        if let Some(entry) = plan.remote_manifest.get(repo_path) {
            transfer_bytes += entry.size;
        }
    }
    for repo_path in &plan.preview.merges {
        if let Some(text) = plan.uploads.get(repo_path) {
            transfer_bytes += text.len() as u64;
        }
    }
    if transfer_bytes > MAX_TRANSFER_BYTES {
        return Err(invalid(format!(
            "sync would transfer {transfer_bytes} bytes, exceeding the {MAX_TRANSFER_BYTES}-byte limit"
        )));
    }

    // Downloads (remote-only changes), staged and verified here;
    // the caller writes them to disk after we return.
    let mut downloads: Vec<DownloadedFile> = Vec::new();
    for repo_path in &plan.preview.downloads {
        let Some(entry) = plan.remote_manifest.get(repo_path) else {
            continue;
        };
        let (fetch_owner, fetch_repo) = if per_language_source(repo_path) {
            (cfg.owner.clone(), cfg.repo.clone())
        } else {
            (target_owner.clone(), target_repo.clone())
        };
        let text = fetch_text(transport, &fetch_owner, &fetch_repo, entry)?;
        let local_rel = to_local_rel(&plan.layout, request, repo_path)
            .ok_or_else(|| invalid(format!("cannot map {repo_path} to a local path")))?;
        downloads.push(DownloadedFile {
            repo_path: repo_path.clone(),
            local_rel,
            text: Some(text),
        });
    }
    // Merged files also replace the local copy.
    for repo_path in &plan.preview.merges {
        let local_rel = to_local_rel(&plan.layout, request, repo_path)
            .ok_or_else(|| invalid(format!("cannot map {repo_path} to a local path")))?;
        let text = if plan.deletions.contains(repo_path) {
            None
        } else {
            plan.uploads.get(repo_path).cloned()
        };
        downloads.push(DownloadedFile {
            repo_path: repo_path.clone(),
            local_rel,
            text,
        });
    }

    // Push: one commit carrying every upload + deletion.
    let mut commit_sha: Option<String> = None;
    let mut new_head = plan
        .target_head
        .clone()
        .unwrap_or_else(|| plan.base_head.clone());
    // Source files in per-language mode are download-only: excluding
    // them here (while keeping them in the internal upload map for
    // merge downloads above) honors the documented scope.
    let has_changes = plan.uploads.keys().any(|p| !per_language_source(p))
        || plan.deletions.iter().any(|p| !per_language_source(p));
    if has_changes {
        if plan.target_head.is_none() {
            transport.create_ref(&target_owner, &target_repo, &plan.branch, &plan.base_head)?;
        }
        let base_commit_tree = transport.get_commit_tree(&cfg.owner, &cfg.repo, &plan.base_head)?;
        let (parent, mut base_tree) = if plan.behind_only || plan.target_head.is_none() {
            (plan.base_head.clone(), base_commit_tree)
        } else {
            let head = plan.target_head.clone().unwrap();
            let tree = transport.get_commit_tree(&target_owner, &target_repo, &head)?;
            (head, tree)
        };

        let mut entries: Vec<TreeEntryInput> = Vec::new();
        for (repo_path, text) in &plan.uploads {
            if per_language_source(repo_path) {
                continue;
            }
            let sha = transport.create_blob(&target_owner, &target_repo, text.as_bytes())?;
            let expected = blob_sha1(text.as_bytes());
            if sha != expected {
                return Err(GithubError::Integrity(format!(
                    "{repo_path}: server returned blob {sha}, expected {expected}"
                )));
            }
            entries.push(TreeEntryInput {
                path: repo_path.clone(),
                sha: Some(sha),
            });
        }
        for repo_path in &plan.deletions {
            if per_language_source(repo_path) {
                continue;
            }
            entries.push(TreeEntryInput {
                path: repo_path.clone(),
                sha: None,
            });
        }
        let mut tree_sha = base_tree.clone();
        for chunk in entries.chunks(256) {
            tree_sha =
                transport.create_tree(&target_owner, &target_repo, Some(&base_tree), chunk)?;
            base_tree = tree_sha.clone();
        }
        let message = if commit_message.trim().is_empty() {
            plan.preview.suggested_message.clone()
        } else {
            commit_message.trim().to_string()
        };
        let new_commit = transport.create_commit(
            &target_owner,
            &target_repo,
            &message,
            &tree_sha,
            &[&parent],
        )?;
        transport.update_ref(&target_owner, &target_repo, &plan.branch, &new_commit)?;
        commit_sha = Some(new_commit.clone());
        new_head = new_commit;
    }

    // Pull request (unless pushing straight to the base branch).
    let mut pr: Option<PrInfo> = None;
    if open_pr && plan.branch != plan.base_branch {
        let head = match plan.target.kind {
            TargetKind::Direct => plan.branch.clone(),
            TargetKind::Fork => format!("{}:{}", plan.target.target_owner, plan.branch),
        };
        let existing = transport.list_open_prs(&cfg.owner, &cfg.repo, &head)?;
        if let Some(found) = existing.into_iter().next() {
            pr = Some(found);
        } else if commit_sha.is_some() || plan.preview.branch_existed {
            let title = match &cfg.branch_mode {
                BranchMode::PerLocale { .. } => {
                    format!("Translations: {}", request_locale(request))
                }
                BranchMode::Shared { .. } => "Translations: sync".to_string(),
            };
            let body = pr_body(&plan);
            match transport.create_pr(
                &cfg.owner,
                &cfg.repo,
                &title,
                &head,
                &plan.base_branch,
                &body,
                draft_pr,
                plan.target.kind == TargetKind::Fork,
            ) {
                Ok(info) => pr = Some(info),
                Err(GithubError::Http { status: 422, .. }) => {
                    // No commits between head and base (e.g. branch
                    // already merged): not an error for the caller.
                    pr = None;
                }
                Err(e) => return Err(e),
            }
        }
    }

    // Resulting remote file set for the local state file.
    let mut new_files: BTreeMap<String, String> = plan
        .remote_manifest
        .iter()
        .map(|(p, e)| (p.clone(), e.sha.clone()))
        .collect();
    for (repo_path, text) in &plan.uploads {
        new_files.insert(repo_path.clone(), blob_sha1(text.as_bytes()));
    }
    for repo_path in &plan.deletions {
        new_files.remove(repo_path);
    }
    // Per-language state only tracks branch-owned files.
    if let Some(locale) = request.locale.as_deref() {
        new_files.retain(|p, _| {
            locale_of(&plan.layout, p).as_deref() == Some(locale)
                || approvals_locale_of(&plan.layout, p).as_deref() == Some(locale)
        });
    }

    Ok(SyncOutcome {
        preview: plan.preview.clone(),
        downloads,
        uploaded: plan
            .uploads
            .keys()
            .filter(|p| !per_language_source(p))
            .cloned()
            .collect(),
        commit_sha,
        pr,
        new_head,
        new_files,
    })
}

fn request_locale(request: &SyncRequest) -> String {
    request.locale.clone().unwrap_or_default()
}

fn pr_body(plan: &InternalPlan) -> String {
    let mut lines = vec![
        "Sent from Fluent Editor.".to_string(),
        String::new(),
        format!("Branch: `{}`", plan.branch),
        format!(
            "Files changed: {}",
            plan.uploads.len() + plan.deletions.len()
        ),
    ];
    if plan.policy.shared_metadata {
        lines.push("Includes shared approval metadata (repository policy).".to_string());
    }
    lines.join("\n")
}
