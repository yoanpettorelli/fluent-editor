//! Shared-metadata policy detection.
//!
//! Approval JSON stays local unless the upstream repository opts
//! in. The opt-in is a maintainer-committed file
//! (`.fluent-editor/github-policy.json` next to the project
//! directory in the repo, or at the repo root) read from the base
//! branch — sync never writes it. Precedence: explicit policy
//! file, then evidence of already-tracked approvals files on the
//! base branch, then the local-only default.

use std::collections::BTreeSet;

use super::config::join_slash;
use super::manifest::{MAX_FILE_BYTES, RemoteEntry};

pub const POLICY_FILE: &str = "github-policy.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PolicySource {
    ExplicitConfig,
    ExistingSharedFiles,
    DefaultLocal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedPolicy {
    pub shared_metadata: bool,
    pub source: PolicySource,
}

impl SharedPolicy {
    pub fn describe(&self) -> &'static str {
        match self.source {
            PolicySource::ExplicitConfig => {
                if self.shared_metadata {
                    "shared approval metadata enabled by repository policy"
                } else {
                    "approval metadata kept local by repository policy"
                }
            }
            PolicySource::ExistingSharedFiles => {
                "shared approval metadata detected (already tracked upstream)"
            }
            PolicySource::DefaultLocal => "approval metadata kept local (default)",
        }
    }
}

/// Candidate policy-file repo paths for a resolved directory, in
/// precedence order. Only the first *existing* one is read.
pub fn policy_candidates(directory: &str) -> Vec<String> {
    let mut out = Vec::new();
    let nested = join_slash(
        &join_slash(directory, crate::metadata::METADATA_DIR_NAME),
        POLICY_FILE,
    );
    out.push(nested);
    let root = join_slash(crate::metadata::METADATA_DIR_NAME, POLICY_FILE);
    if root != *out.first().unwrap() {
        out.push(root);
    }
    out
}

pub fn find_entry<'a>(entries: &'a [RemoteEntry], path: &str) -> Option<&'a RemoteEntry> {
    // Same regular-file/size discipline as catalog blobs: the policy
    // file is fetched and parsed before any sync decision.
    entries.iter().find(|e| {
        e.path == path && e.kind == "blob" && e.mode == "100644" && e.size <= MAX_FILE_BYTES
    })
}

/// Does the tree already track approvals files under `directory`?
/// Only regular-file blobs that are siblings of a tracked catalog
/// count as evidence — a lone stray `*.approvals.json` planted anywhere
/// under the directory must not flip the shared-metadata policy on.
pub fn has_tracked_approvals(entries: &[RemoteEntry], directory: &str) -> bool {
    let prefix = if directory.is_empty() {
        String::new()
    } else {
        format!("{directory}/")
    };
    let regular: BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.kind == "blob" && e.mode == "100644")
        .map(|e| e.path.as_str())
        .collect();
    entries.iter().any(|e| {
        e.kind == "blob"
            && e.mode == "100644"
            && e.path.starts_with(&prefix)
            && e.path.ends_with(crate::metadata::APPROVALS_SUFFIX)
            && !e.path.contains("/.fluent-editor/")
            && e.path
                .strip_suffix(crate::metadata::APPROVALS_SUFFIX)
                .is_some_and(|stem| regular.contains(format!("{stem}.ftl").as_str()))
    })
}

/// Parse the `shared_metadata` flag from a policy document.
/// Malformed documents count as "no explicit policy".
pub fn parse_policy(text: &str) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value.get("shared_metadata")?.as_bool()
}

/// Decide the effective policy from the explicit flag (when a
/// policy file was found and read) and tracked-file evidence.
pub fn decide(explicit: Option<bool>, has_approvals: bool) -> SharedPolicy {
    match explicit {
        Some(flag) => SharedPolicy {
            shared_metadata: flag,
            source: PolicySource::ExplicitConfig,
        },
        None if has_approvals => SharedPolicy {
            shared_metadata: true,
            source: PolicySource::ExistingSharedFiles,
        },
        None => SharedPolicy {
            shared_metadata: false,
            source: PolicySource::DefaultLocal,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> RemoteEntry {
        RemoteEntry {
            path: path.into(),
            sha: "s".into(),
            size: 1,
            mode: "100644".into(),
            kind: "blob".into(),
        }
    }

    #[test]
    fn precedence_is_explicit_then_existing_then_default() {
        assert_eq!(
            decide(Some(false), true),
            SharedPolicy {
                shared_metadata: false,
                source: PolicySource::ExplicitConfig
            }
        );
        assert_eq!(
            decide(Some(true), false).source,
            PolicySource::ExplicitConfig
        );
        assert!(decide(None, true).shared_metadata);
        assert_eq!(decide(None, true).source, PolicySource::ExistingSharedFiles);
        assert!(!decide(None, false).shared_metadata);
    }

    #[test]
    fn candidates_prefer_project_dir_then_repo_root() {
        let c = policy_candidates("apps/web");
        assert_eq!(c[0], "apps/web/.fluent-editor/github-policy.json");
        assert_eq!(c[1], ".fluent-editor/github-policy.json");
        let root = policy_candidates("");
        assert_eq!(root, vec![".fluent-editor/github-policy.json".to_string()]);
    }

    #[test]
    fn tracked_approvals_detected_under_directory_only() {
        let entries = vec![
            entry("locales/fr/app.ftl"),
            entry("locales/fr/app.approvals.json"),
            entry("other/app.ftl"),
            entry("other/app.approvals.json"),
        ];
        assert!(has_tracked_approvals(&entries, ""));
        assert!(has_tracked_approvals(&entries, "locales/fr"));
        assert!(!has_tracked_approvals(&entries, "docs"));
        // A lone approvals file with no sibling catalog is no evidence.
        let stray = vec![entry("locales/fr/app.approvals.json")];
        assert!(!has_tracked_approvals(&stray, ""));
        assert_eq!(parse_policy("{\"shared_metadata\": true}"), Some(true));
        assert_eq!(parse_policy("not json"), None);
        assert_eq!(parse_policy("{}"), None);
    }
}
