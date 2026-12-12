//! Local connection configuration (`.fluent-editor/github.json`).
//!
//! This file is **never synced**: it holds the user's manual
//! directory/source choices and caches the discovered layout. The
//! repository-level opt-in for shared approval metadata lives in a
//! different file that sync only reads (`github-policy.json`, see
//! [`super::policy`]).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{GithubError, GithubResult, invalid};
use crate::project::atomic_write;

pub const CONFIG_FILE: &str = "github.json";
pub const CONFIG_VERSION: u64 = 1;

/// Local locales-container candidates, mirroring `project.rs`.
pub const CONTAINER_CANDIDATES: &[&str] =
    &["locales", "l10n", "i18n", "localization", "localisation"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BranchMode {
    Shared { branch: String },
    PerLocale { prefix: String },
}

impl Default for BranchMode {
    fn default() -> Self {
        BranchMode::Shared {
            branch: "fluent-editor/translations".to_string(),
        }
    }
}

impl Serialize for BranchMode {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        match self {
            BranchMode::Shared { branch } => {
                let mut m = serde_json::Map::new();
                m.insert("type".into(), "shared".into());
                m.insert("branch".into(), branch.clone().into());
                Ok(serde::ser::Serialize::serialize(
                    &serde_json::Value::Object(m),
                    ser,
                )?)
            }
            BranchMode::PerLocale { prefix } => {
                let mut m = serde_json::Map::new();
                m.insert("type".into(), "per_locale".into());
                m.insert("prefix".into(), prefix.clone().into());
                Ok(serde::ser::Serialize::serialize(
                    &serde_json::Value::Object(m),
                    ser,
                )?)
            }
        }
    }
}

impl<'de> Deserialize<'de> for BranchMode {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(de)?;
        let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match ty {
            "per_locale" => Ok(BranchMode::PerLocale {
                prefix: v
                    .get("prefix")
                    .and_then(|p| p.as_str())
                    .unwrap_or("fluent-editor/")
                    .to_string(),
            }),
            _ => Ok(BranchMode::Shared {
                branch: v
                    .get("branch")
                    .and_then(|b| b.as_str())
                    .unwrap_or("fluent-editor/translations")
                    .to_string(),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetMode {
    /// Maintainer if the token user can write upstream, else fork.
    #[default]
    Auto,
    Direct,
    Fork,
}

/// The local connection config for one repository.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemoteConfig {
    pub version: u64,
    pub owner: String,
    pub repo: String,
    /// Manual repository directory (prefix). `None` = auto-discover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    /// Discovered locales container relative to the project root
    /// (`""` = locales at the project root / single-locale folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locales_root_rel: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub single_locale: bool,
    /// Manual source-language choice (validated against discovery).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_locale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub branch_mode: BranchMode,
    #[serde(default)]
    pub target_mode: TargetMode,
}

fn is_false(v: &bool) -> bool {
    !v
}

impl RemoteConfig {
    pub fn new(owner: impl Into<String>, repo: impl Into<String>) -> Self {
        Self {
            version: CONFIG_VERSION,
            owner: owner.into(),
            repo: repo.into(),
            directory: None,
            locales_root_rel: None,
            single_locale: false,
            source_locale: None,
            base_branch: None,
            branch_mode: BranchMode::default(),
            target_mode: TargetMode::Auto,
        }
    }

    /// Validate all user-editable fields (owner/repo/branch refs).
    pub fn validate(&self) -> GithubResult<()> {
        validate_owner(&self.owner)?;
        validate_repo(&self.repo)?;
        if let Some(dir) = &self.directory {
            normalize_repo_dir(dir)?;
        }
        if let Some(base) = &self.base_branch {
            validate_branch_name(base)?;
        }
        match &self.branch_mode {
            BranchMode::Shared { branch } => {
                validate_branch_name(branch)?;
                // A sync branch equal to the base branch would push
                // directly to base with no PR — refuse it at the config
                // boundary (and again at plan time for the case where
                // the base comes from the repository default).
                if self.base_branch.as_deref() == Some(branch.as_str()) {
                    return Err(invalid(format!(
                        "sync branch “{branch}” is also the base branch; sync would push directly to base"
                    )));
                }
            }
            BranchMode::PerLocale { prefix } => {
                // Validate by appending a probe locale code.
                validate_branch_name(&format!("{prefix}fr"))?;
            }
        }
        if self.version != CONFIG_VERSION {
            return Err(invalid(format!(
                "unsupported config version {}",
                self.version
            )));
        }
        Ok(())
    }

    /// Record a discovered layout (clears manual directory when the
    /// directory changed, so stale caches never survive re-discovery).
    pub fn apply_layout(&mut self, layout: &super::discover::DiscoveredLayout) {
        if self.directory.as_deref() != Some(layout.directory.as_str()) {
            self.directory = Some(layout.directory.clone());
        }
        self.locales_root_rel = Some(layout.locales_root_rel.clone());
        self.single_locale = layout.single_locale;
    }

    /// Branch for a sync of `locale` (per-language mode requires it).
    pub fn branch_for(&self, locale: Option<&str>) -> GithubResult<String> {
        match &self.branch_mode {
            BranchMode::Shared { branch } => Ok(branch.clone()),
            BranchMode::PerLocale { prefix } => {
                let locale =
                    locale.ok_or_else(|| invalid("per-language sync needs a selected language"))?;
                let locale = crate::project::validate_locale_code(locale).map_err(invalid)?;
                let branch = format!("{prefix}{locale}");
                validate_branch_name(&branch)?;
                if self.base_branch.as_deref() == Some(branch.as_str()) {
                    return Err(invalid(format!(
                        "sync branch “{branch}” is also the base branch; sync would push directly to base"
                    )));
                }
                Ok(branch)
            }
        }
    }

    pub fn resolved_directory(&self) -> String {
        self.directory.clone().unwrap_or_default()
    }
}

/// A checkout layout resolved for path mapping, decoupled from the
/// persisted config so discovery results can be used pre-save.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedLayout {
    pub directory: String,
    pub locales_root_rel: String,
    pub single_locale: bool,
}

impl ResolvedLayout {
    pub fn from_config(config: &RemoteConfig) -> Self {
        Self {
            directory: config.resolved_directory(),
            locales_root_rel: config.locales_root_rel.clone().unwrap_or_default(),
            single_locale: config.single_locale,
        }
    }

    fn strip_directory<'a>(&self, path: &'a str) -> Option<&'a str> {
        if self.directory.is_empty() {
            Some(path)
        } else if let Some(rest) = path.strip_prefix(&format!("{}/", self.directory)) {
            Some(rest)
        } else if path == self.directory {
            Some("")
        } else {
            None
        }
    }

    fn strip_locales_root<'a>(&self, rel: &'a str) -> Option<&'a str> {
        if self.single_locale || self.locales_root_rel.is_empty() {
            Some(rel)
        } else if let Some(rest) = rel.strip_prefix(&format!("{}/", self.locales_root_rel)) {
            Some(rest)
        } else {
            None
        }
    }

    /// `(locale, catalog_rel)` for a catalog path inside the layout.
    /// Single-locale layouts report the directory name as locale.
    pub fn catalog_location(&self, repo_path: &str) -> Option<(String, String)> {
        let rel = self.strip_directory(repo_path)?;
        let rest = self.strip_locales_root(rel)?;
        // Every segment must be a plain name: no dot segments, and no
        // backslashes/colons/control chars that become separators or
        // drive-relative paths when the path is materialized on disk
        // (notably Windows, where `\` and `C:` in a remote tree entry
        // would escape the project root on join).
        if rest.split('/').any(|c| !valid_path_segment(c)) {
            return None;
        }
        if self.single_locale {
            if rest.is_empty() || !rest.ends_with(".ftl") {
                return None;
            }
            let locale = self
                .directory
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("locale")
                .to_string();
            return Some((locale, rest.to_string()));
        }
        let (locale, catalog) = rest.split_once('/')?;
        if locale.is_empty() || catalog.is_empty() || !catalog.ends_with(".ftl") {
            return None;
        }
        Some((locale.to_string(), catalog.to_string()))
    }

    pub fn is_catalog_path(&self, repo_path: &str) -> bool {
        self.catalog_location(repo_path).is_some()
    }

    /// Approvals JSON for a catalog repo path, when shared.
    pub fn approvals_repo_path(&self, catalog_repo_path: &str) -> Option<String> {
        if !self.is_catalog_path(catalog_repo_path) {
            return None;
        }
        let stem = catalog_repo_path.strip_suffix(".ftl")?;
        Some(format!("{stem}{}", crate::metadata::APPROVALS_SUFFIX))
    }

    /// Is `repo_path` inside the sync scope? Catalogs always;
    /// approvals files only when `shared_metadata` is enabled.
    /// Editor files (`.fluent-editor/**`) are never in scope.
    pub fn in_scope(&self, repo_path: &str, shared_metadata: bool) -> bool {
        if repo_path.starts_with(".fluent-editor/") || repo_path.contains("/.fluent-editor/") {
            return false;
        }
        if self.is_catalog_path(repo_path) {
            return true;
        }
        if shared_metadata
            && let Some(catalog) = repo_path.strip_suffix(crate::metadata::APPROVALS_SUFFIX)
        {
            let catalog = format!("{catalog}.ftl");
            return self.is_catalog_path(&catalog);
        }
        false
    }

    /// Repo path for a project-relative local path (`locales/fr/app.ftl`).
    pub fn repo_path_for_local_rel(&self, project_rel: &Path) -> Option<String> {
        let rel = path_to_slash(project_rel);
        if rel.is_empty() || rel.starts_with("../") || rel == ".." {
            return None;
        }
        let in_locales = if self.single_locale {
            true
        } else if self.locales_root_rel.is_empty() {
            rel.contains('/')
        } else {
            // Either the local path already includes the container
            // (`locales/fr/app.ftl` from the project root) or the
            // opened folder *is* the container (`fr/app.ftl`).
            true
        };
        if !in_locales {
            return None;
        }
        let under_locales = if self.single_locale
            || self.locales_root_rel.is_empty()
            || rel.starts_with(&format!("{}/", self.locales_root_rel))
        {
            rel.clone()
        } else {
            join_slash(&self.locales_root_rel, &rel)
        };
        Some(join_slash(&self.directory, &under_locales))
    }

    /// Project-relative path for a repo path inside the layout.
    pub fn local_rel_for_repo_path(&self, repo_path: &str) -> Option<PathBuf> {
        let rel = self.strip_directory(repo_path)?;
        if rel.is_empty() || rel.split('/').any(|c| !valid_path_segment(c)) {
            return None;
        }
        Some(PathBuf::from(
            rel.replace('/', std::path::MAIN_SEPARATOR_STR),
        ))
    }
}

/// A single remote path segment that is safe to materialize on any
/// platform: non-empty, not `.`/`..`, and free of backslashes, colons,
/// and control characters (Windows drive/ADS/UNC tricks).
pub(crate) fn valid_path_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('\\')
        && !segment.contains(':')
        && !segment.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}')
}

pub fn join_slash(prefix: &str, rest: &str) -> String {
    match (prefix.is_empty(), rest.is_empty()) {
        (true, _) => rest.to_string(),
        (_, true) => prefix.to_string(),
        _ => format!("{prefix}/{rest}"),
    }
}

pub fn path_to_slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn validate_owner(owner: &str) -> GithubResult<()> {
    let ok = !owner.is_empty()
        && owner.len() <= 39
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--");
    if ok {
        Ok(())
    } else {
        Err(invalid(format!(
            "“{owner}” is not a valid GitHub owner (user or organization)"
        )))
    }
}

pub fn validate_repo(repo: &str) -> GithubResult<()> {
    let ok = !repo.is_empty()
        && repo.len() <= 100
        && repo != "."
        && repo != ".."
        && !repo.ends_with(".git")
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(invalid(format!("“{repo}” is not a valid repository name")))
    }
}

/// Normalize a manual repository directory: empty ⇒ repo root.
pub fn normalize_repo_dir(dir: &str) -> GithubResult<Option<String>> {
    let dir = dir.trim().trim_matches('/');
    if dir.is_empty() {
        return Ok(None);
    }
    if dir.contains('\\')
        || dir
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
        || dir.chars().any(|c| (c as u32) < 0x20)
    {
        return Err(invalid(format!(
            "directory “{dir}” must be a plain relative path inside the repository"
        )));
    }
    Ok(Some(dir.to_string()))
}

/// Subset of `git check-ref-format` sufficient for branch names we
/// create or accept from config.
pub fn validate_branch_name(name: &str) -> GithubResult<()> {
    let bad = name.is_empty()
        || name.len() > 255
        || name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with(".lock")
        || name.ends_with('.')
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name == "@"
        || name.chars().any(|c| {
            (c as u32) < 0x20
                || c == 0x7f as char
                || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
        || name
            .split('/')
            .any(|comp| comp.is_empty() || comp.starts_with('.') || comp.ends_with(".lock"));
    if bad {
        Err(invalid(format!("“{name}” is not a valid git branch name")))
    } else {
        Ok(())
    }
}

pub fn config_path(root: &Path) -> PathBuf {
    crate::metadata::metadata_dir(root).join(CONFIG_FILE)
}

/// Deterministic rendering: fixed struct field order, 2-space
/// indent, trailing newline (same discipline as approvals JSON).
pub fn render_config(config: &RemoteConfig) -> String {
    let mut text = serde_json::to_string_pretty(config).unwrap_or_default();
    text.push('\n');
    text
}

pub fn save_config(root: &Path, config: &RemoteConfig) -> GithubResult<()> {
    config.validate()?;
    if crate::metadata::metadata_dir_is_symlink(root) {
        return Err(GithubError::Io(
            "metadata directory is a symlink; refusing to write through it".to_string(),
        ));
    }
    atomic_write(&config_path(root), &render_config(config)).map_err(GithubError::from)
}

/// Load the local config; `None` covers missing/malformed/invalid —
/// a broken config must never make a project unopenable.
pub fn load_config(root: &Path) -> Option<RemoteConfig> {
    if crate::metadata::metadata_dir_is_symlink(root) {
        return None;
    }
    let text =
        crate::metadata::read_capped_text(&config_path(root), crate::metadata::MAX_METADATA_BYTES)?;
    let config: RemoteConfig = serde_json::from_str(&text).ok()?;
    config.validate().ok()?;
    Some(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_names_validated() {
        for ok in [
            "main",
            "fluent-editor/translations",
            "fluent-editor/fr",
            "release/1.2",
        ] {
            assert!(validate_branch_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "a..b",
            "a b",
            "a~b",
            "a@{b}",
            "a//b",
            ".hidden/x",
            "x.lock",
            "/x",
            "x/",
        ] {
            assert!(validate_branch_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn owner_repo_directory_validated() {
        assert!(validate_owner("acme").is_ok());
        assert!(validate_owner("-acme").is_err());
        assert!(validate_owner("ac me").is_err());
        assert!(validate_repo("my-app_1.2").is_ok());
        assert!(validate_repo("a/b").is_err());
        assert!(validate_repo("x.git").is_err());
        assert_eq!(normalize_repo_dir("").unwrap(), None);
        assert_eq!(
            normalize_repo_dir("/apps/web/").unwrap().unwrap(),
            "apps/web"
        );
        assert!(normalize_repo_dir("../escape").is_err());
        assert!(normalize_repo_dir("a\\b").is_err());
    }

    #[test]
    fn scope_excludes_editor_files_and_gates_approvals() {
        let layout = ResolvedLayout {
            directory: "apps/web".into(),
            locales_root_rel: "locales".into(),
            single_locale: false,
        };
        let ftl = "apps/web/locales/fr/app.ftl";
        let approvals = "apps/web/locales/fr/app.approvals.json";
        assert!(layout.in_scope(ftl, false));
        assert!(
            !layout.in_scope(approvals, false),
            "approvals local by default"
        );
        assert!(layout.in_scope(approvals, true));
        assert!(!layout.in_scope("apps/web/.fluent-editor/github.json", true));
        assert!(!layout.in_scope("apps/web/.fluent-editor/github-policy.json", true));
        assert!(!layout.in_scope("apps/web/src/main.rs", true));
        assert!(
            !layout.in_scope("locales/fr/app.ftl", true),
            "outside directory"
        );
        assert_eq!(
            layout
                .repo_path_for_local_rel(Path::new("locales/fr/app.ftl"))
                .unwrap(),
            ftl
        );
        assert_eq!(
            layout.local_rel_for_repo_path(ftl).unwrap(),
            Path::new("locales/fr/app.ftl")
        );
    }

    #[test]
    fn remote_paths_with_traversal_segments_are_rejected() {
        let layout = ResolvedLayout {
            directory: String::new(),
            locales_root_rel: String::new(),
            single_locale: false,
        };
        // Backslash traversal (Windows separator) must not slip through.
        assert_eq!(
            layout.local_rel_for_repo_path("locales/fr\\..\\..\\evil.ftl"),
            None
        );
        // Drive-letter form.
        assert_eq!(layout.local_rel_for_repo_path("C:/evil.ftl"), None);
        // Dot segments and parent traversal.
        assert_eq!(layout.local_rel_for_repo_path("locales/./fr/app.ftl"), None);
        assert_eq!(
            layout.local_rel_for_repo_path("locales/../fr/app.ftl"),
            None
        );
        assert!(!layout.is_catalog_path("C:/evil.ftl"));
        // Ordinary paths still work.
        assert!(layout.local_rel_for_repo_path("fr/app.ftl").is_some());
    }

    #[test]
    fn sync_branch_equal_to_base_branch_is_rejected() {
        let mut config = RemoteConfig::new("acme", "app");
        config.base_branch = Some("main".into());
        config.branch_mode = BranchMode::Shared {
            branch: "main".into(),
        };
        assert!(config.validate().is_err());
        config.branch_mode = BranchMode::Shared {
            branch: "fluent-editor/translations".into(),
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn config_roundtrips_and_is_deterministic() {
        let mut config = RemoteConfig::new("acme", "app");
        config.directory = Some("apps/web".into());
        config.branch_mode = BranchMode::PerLocale {
            prefix: "fluent-editor/".into(),
        };
        let text = render_config(&config);
        assert!(text.ends_with("}\n"));
        let parsed: RemoteConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(render_config(&parsed), text);
        assert_eq!(parsed.branch_for(Some("fr")).unwrap(), "fluent-editor/fr");
        assert!(parsed.branch_for(None).is_err());
    }
}
