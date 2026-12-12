//! Local sync bookkeeping (`.fluent-editor/github-state.json`).
//!
//! Per-machine only: last synced head and per-file blob SHAs per
//! branch. Never uploaded, no secrets, no absolute paths. Advanced
//! only after a fully successful sync; a crash leaves stale state
//! that simply re-classifies by content equality next time.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{GithubError, GithubResult};
use crate::project::atomic_write;

pub const STATE_FILE: &str = "github-state.json";
pub const STATE_VERSION: u64 = 1;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BranchState {
    #[serde(default)]
    pub last_synced_commit: String,
    /// repo path -> git blob SHA at last sync.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SyncState {
    pub version: u64,
    #[serde(default)]
    pub branches: BTreeMap<String, BranchState>,
}

impl SyncState {
    pub fn new() -> Self {
        Self {
            version: STATE_VERSION,
            branches: BTreeMap::new(),
        }
    }

    pub fn branch<'a>(&'a self, branch: &str) -> Option<&'a BranchState> {
        self.branches.get(branch)
    }
}

pub fn state_path(root: &Path) -> PathBuf {
    crate::metadata::metadata_dir(root).join(STATE_FILE)
}

pub fn load_state(root: &Path) -> SyncState {
    if crate::metadata::metadata_dir_is_symlink(root) {
        return SyncState::new();
    }
    let Some(text) =
        crate::metadata::read_capped_text(&state_path(root), crate::metadata::MAX_METADATA_BYTES)
    else {
        return SyncState::new();
    };
    serde_json::from_str(&text).unwrap_or_else(|_| SyncState::new())
}

pub fn save_state(root: &Path, state: &SyncState) -> GithubResult<()> {
    if crate::metadata::metadata_dir_is_symlink(root) {
        return Err(GithubError::Io(
            "metadata directory is a symlink; refusing to write through it".to_string(),
        ));
    }
    let mut state = state.clone();
    state.version = STATE_VERSION;
    let mut text = serde_json::to_string_pretty(&state).unwrap_or_default();
    text.push('\n');
    atomic_write(&state_path(root), &text).map_err(GithubError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_roundtrips_in_temp_dir() {
        let root =
            std::env::temp_dir().join(format!("fluent-editor-ghstate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut state = SyncState::new();
        state.branches.insert(
            "fluent-editor/fr".into(),
            BranchState {
                last_synced_commit: "abc123".into(),
                files: BTreeMap::from([("locales/fr/app.ftl".into(), "def456".into())]),
            },
        );
        save_state(&root, &state).unwrap();
        let loaded = load_state(&root);
        assert_eq!(
            loaded
                .branch("fluent-editor/fr")
                .unwrap()
                .last_synced_commit,
            "abc123"
        );
        assert_eq!(
            loaded.branch("fluent-editor/fr").unwrap().files["locales/fr/app.ftl"],
            "def456"
        );
        // Malformed state falls back to empty, never errors.
        std::fs::write(state_path(&root), "garbage").unwrap();
        assert!(load_state(&root).branches.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
