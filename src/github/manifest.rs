//! Remote tree entries, sync-scope filtering, and git blob SHA-1.

use std::collections::{BTreeMap, BTreeSet};

use sha1::{Digest, Sha1};

use super::config::ResolvedLayout;

/// One entry of a (recursive) git tree listing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteEntry {
    pub path: String,
    pub sha: String,
    pub size: u64,
    pub mode: String,
    pub kind: String,
}

/// path -> entry, for blob entries inside the sync scope.
pub type Manifest = BTreeMap<String, RemoteEntry>;

/// Files larger than this are skipped with a warning: the API
/// rejects >100 MB outright and degrades well before that, and
/// catalogs that large are outside the editor's comfort zone.
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;

/// Filter tree entries to the sync scope. Returns the manifest and
/// human-readable warnings for in-scope-looking paths that were
/// skipped (wrong mode, oversize, malformed catalog location).
pub fn build_manifest(
    entries: &[RemoteEntry],
    layout: &ResolvedLayout,
    shared_metadata: bool,
) -> (Manifest, Vec<String>) {
    let mut manifest = Manifest::new();
    let mut warnings = Vec::new();
    let mut candidates: Vec<&RemoteEntry> = Vec::new();
    for entry in entries {
        let relevant =
            entry.path.ends_with(".ftl") || entry.path.ends_with(crate::metadata::APPROVALS_SUFFIX);
        if !relevant || !layout.in_scope(&entry.path, shared_metadata) {
            continue;
        }
        if entry.kind != "blob" || entry.mode != "100644" {
            warnings.push(format!(
                "{}: skipped (mode {}, not a regular file)",
                entry.path, entry.mode
            ));
            continue;
        }
        if entry.size > MAX_FILE_BYTES {
            warnings.push(format!(
                "{}: skipped ({} bytes exceeds the sync size limit)",
                entry.path, entry.size
            ));
            continue;
        }
        candidates.push(entry);
    }
    // Case-insensitive filesystems (default APFS/NTFS) would map two
    // distinct git paths onto one file, silently overwriting one
    // download with another. Refuse every path in a collision group.
    let mut folded: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for entry in &candidates {
        folded
            .entry(entry.path.to_ascii_lowercase())
            .or_default()
            .insert(entry.path.as_str());
    }
    for entry in candidates {
        let group = &folded[&entry.path.to_ascii_lowercase()];
        if group.len() > 1 {
            let other = group
                .iter()
                .find(|p| **p != entry.path)
                .copied()
                .unwrap_or("");
            warnings.push(format!(
                "{}: skipped (case-insensitive collision with {other})",
                entry.path
            ));
            continue;
        }
        manifest.insert(entry.path.clone(), entry.clone());
    }
    (manifest, warnings)
}

/// The git blob SHA-1 for `contents` — the identity the Trees API
/// uses, computed locally so uploads can be verified against the
/// server-returned SHA and downloads before parsing.
pub fn blob_sha1(contents: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", contents.len()).as_bytes());
    hasher.update(contents);
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_sha1_matches_known_vectors() {
        // Empty blob and "hello\n" blob, from git's own test vectors.
        assert_eq!(blob_sha1(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
        assert_eq!(
            blob_sha1(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        assert_ne!(blob_sha1(b"hello"), blob_sha1(b"hello\n"));
    }

    #[test]
    fn manifest_filters_scope_modes_and_sizes() {
        let layout = ResolvedLayout {
            directory: String::new(),
            locales_root_rel: "locales".into(),
            single_locale: false,
        };
        let entry = |path: &str, mode: &str, size: u64| RemoteEntry {
            path: path.into(),
            sha: "s".into(),
            size,
            mode: mode.into(),
            kind: "blob".into(),
        };
        let entries = vec![
            entry("locales/fr/app.ftl", "100644", 10),
            entry("locales/fr/app.approvals.json", "100644", 10), // local-only: excluded
            entry("locales/fr/link.ftl", "120000", 10),           // symlink: warning
            entry("locales/fr/big.ftl", "100644", MAX_FILE_BYTES + 1),
            entry("src/code.ftl", "100644", 10), // outside layout
            entry("locales/fr/util.rs", "100644", 10),
        ];
        let (manifest, warnings) = build_manifest(&entries, &layout, false);
        assert_eq!(manifest.len(), 1);
        assert!(manifest.contains_key("locales/fr/app.ftl"));
        assert_eq!(warnings.len(), 2);
        let (shared, _) = build_manifest(&entries, &layout, true);
        assert_eq!(shared.len(), 2, "approvals join only when shared");
    }

    #[test]
    fn case_insensitive_collisions_are_skipped() {
        let layout = ResolvedLayout {
            directory: String::new(),
            locales_root_rel: "locales".into(),
            single_locale: false,
        };
        let entry = |path: &str| RemoteEntry {
            path: path.into(),
            sha: "s".into(),
            size: 10,
            mode: "100644".into(),
            kind: "blob".into(),
        };
        let entries = vec![
            entry("locales/fr/app.ftl"),
            entry("locales/fr/App.ftl"),
            entry("locales/fr/menu.ftl"),
        ];
        let (manifest, warnings) = build_manifest(&entries, &layout, false);
        assert!(manifest.contains_key("locales/fr/menu.ftl"), "{manifest:?}");
        assert!(!manifest.contains_key("locales/fr/app.ftl"));
        assert!(!manifest.contains_key("locales/fr/App.ftl"));
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }
}
