//! Pure three-way classification of scoped paths.
//!
//! Inputs are blob-SHA manifests (local disk, remote branch,
//! merge-base ancestor). No I/O: the orchestrator fetches texts
//! only for paths classified [`PlanKind::BothChanged`].

use std::collections::{BTreeMap, BTreeSet};

use super::manifest::Manifest;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlanKind {
    Unchanged,
    /// Local differs from base (or is new): push it.
    Upload,
    /// Remote differs from base (or is new): pull it.
    Download,
    /// Both sides moved: needs a merge attempt.
    BothChanged,
    /// Upload a deletion (only approvals files: revoking the last
    /// approval removes the file, and that must be pushable).
    DeleteRemote,
    /// Refused automatically; resolve manually.
    Conflict(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilePlan {
    pub repo_path: String,
    pub kind: PlanKind,
}

fn is_approvals(path: &str) -> bool {
    path.ends_with(crate::metadata::APPROVALS_SUFFIX)
}

/// Classify every path in the union of the three manifests.
/// `previously_synced` distinguishes "deleted locally" (the file
/// was synced before) from "never downloaded yet" (first sync).
pub fn classify(
    local: &BTreeMap<String, String>,
    remote: &Manifest,
    base: &Manifest,
    previously_synced: &BTreeSet<String>,
) -> Vec<FilePlan> {
    let mut paths: BTreeSet<&str> = BTreeSet::new();
    paths.extend(local.keys().map(String::as_str));
    paths.extend(remote.keys().map(String::as_str));
    paths.extend(base.keys().map(String::as_str));

    paths
        .into_iter()
        .map(|path| {
            let l = local.get(path).map(String::as_str);
            let r = remote.get(path).map(|e| e.sha.as_str());
            let b = base.get(path).map(|e| e.sha.as_str());
            let kind = match (l, r, b) {
                (Some(l), Some(r), _) if l == r => PlanKind::Unchanged,
                (None, None, _) => PlanKind::Unchanged,
                // Local-only change (incl. brand-new local files).
                (Some(_), r, b) if r == b => PlanKind::Upload,
                // Remote-only change (incl. brand-new remote files).
                (l, Some(_), b) if l == b => PlanKind::Download,
                (None, Some(_), None) => PlanKind::Download,
                (Some(_), None, None) => PlanKind::Upload,
                // Deletions. A path that was never synced and is
                // absent locally is simply not downloaded yet.
                (None, Some(_), Some(b)) if Some(b) == r => {
                    if !previously_synced.contains(path) {
                        PlanKind::Download
                    } else if is_approvals(path) {
                        PlanKind::DeleteRemote
                    } else {
                        PlanKind::Conflict(format!(
                            "{path} was deleted locally but still exists upstream"
                        ))
                    }
                }
                (Some(_), None, Some(b)) if Some(b) == l => PlanKind::Conflict(format!(
                    "{path} was deleted upstream; refusing to delete the local file"
                )),
                (Some(_), Some(_), Some(_)) => PlanKind::BothChanged,
                _ => PlanKind::BothChanged,
            };
            FilePlan {
                repo_path: path.to_string(),
                kind,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::manifest::RemoteEntry;

    fn manifest(pairs: &[(&str, &str)]) -> Manifest {
        pairs
            .iter()
            .map(|(p, s)| {
                (
                    (*p).to_string(),
                    RemoteEntry {
                        path: (*p).to_string(),
                        sha: (*s).to_string(),
                        size: 1,
                        mode: "100644".into(),
                        kind: "blob".into(),
                    },
                )
            })
            .collect()
    }

    fn local(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(p, s)| ((*p).to_string(), (*s).to_string()))
            .collect()
    }

    fn kind(plans: &[FilePlan], path: &str) -> PlanKind {
        plans
            .iter()
            .find(|p| p.repo_path == path)
            .unwrap()
            .kind
            .clone()
    }

    #[test]
    fn classification_table() {
        let base = manifest(&[
            ("a.ftl", "1"),
            ("b.ftl", "1"),
            ("c.ftl", "1"),
            ("d.ftl", "1"),
            ("gone-remote.ftl", "1"),
            ("gone-local.ftl", "1"),
            ("app.approvals.json", "1"),
        ]);
        let remote = manifest(&[
            ("a.ftl", "1"),              // unchanged
            ("b.ftl", "1"),              // local uploads
            ("c.ftl", "2"),              // downloads
            ("d.ftl", "2"),              // both changed
            ("gone-local.ftl", "1"),     // deleted locally
            ("app.approvals.json", "1"), // deleted locally (approvals)
            ("new-remote.ftl", "1"),
            // gone-remote deleted upstream
        ]);
        let local_map = local(&[
            ("a.ftl", "1"),
            ("b.ftl", "2"),
            ("c.ftl", "1"),
            ("d.ftl", "3"),
            ("gone-remote.ftl", "1"),
            ("new-local.ftl", "1"),
            // gone-local + approvals deleted locally
        ]);
        let synced: BTreeSet<String> = ["gone-local.ftl", "app.approvals.json"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let plans = classify(&local_map, &remote, &base, &synced);
        assert_eq!(kind(&plans, "a.ftl"), PlanKind::Unchanged);
        assert_eq!(kind(&plans, "b.ftl"), PlanKind::Upload);
        assert_eq!(kind(&plans, "c.ftl"), PlanKind::Download);
        assert_eq!(kind(&plans, "d.ftl"), PlanKind::BothChanged);
        assert_eq!(kind(&plans, "new-local.ftl"), PlanKind::Upload);
        assert_eq!(kind(&plans, "new-remote.ftl"), PlanKind::Download);
        assert_eq!(kind(&plans, "app.approvals.json"), PlanKind::DeleteRemote);
        assert!(matches!(
            kind(&plans, "gone-local.ftl"),
            PlanKind::Conflict(_)
        ));
        assert!(matches!(
            kind(&plans, "gone-remote.ftl"),
            PlanKind::Conflict(_)
        ));
    }

    #[test]
    fn approvals_deletion_only_when_path_is_approvals() {
        let base = manifest(&[("x/app.approvals.json", "1"), ("x/app.ftl", "1")]);
        let remote = base.clone();
        let synced: BTreeSet<String> = ["x/app.approvals.json"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let plans = classify(&local(&[("x/app.ftl", "1")]), &remote, &base, &synced);
        assert_eq!(kind(&plans, "x/app.approvals.json"), PlanKind::DeleteRemote);
    }

    #[test]
    fn never_synced_absent_local_file_downloads_instead_of_conflicting() {
        let base = manifest(&[("de/app.ftl", "1")]);
        let remote = base.clone();
        let plans = classify(&local(&[]), &remote, &base, &BTreeSet::new());
        assert_eq!(kind(&plans, "de/app.ftl"), PlanKind::Download);
        let synced: BTreeSet<String> = ["de/app.ftl"].iter().map(|s| s.to_string()).collect();
        let plans = classify(&local(&[]), &remote, &base, &synced);
        assert!(matches!(kind(&plans, "de/app.ftl"), PlanKind::Conflict(_)));
    }
}
