//! Recent projects for the welcome screen.
//!
//! A small newest-first list (max [`MAX_RECENT`]) persisted as one
//! escaped path per line in the OS config directory
//! (`~/Library/Application Support/FluentEditor/` on macOS,
//! `$XDG_CONFIG_HOME/fluent-editor/` or `~/.config/fluent-editor/`
//! on Linux/Unix, `%APPDATA%\FluentEditor\` on Windows). Loading is
//! lenient: missing/unreadable files and vanished folders simply
//! yield a shorter (or empty) list.

use std::path::{Path, PathBuf};

use fluent_editor::project::atomic_write;

pub const MAX_RECENT: usize = 8;
pub const RECENT_FILE: &str = "recent-projects.txt";

#[derive(Clone, Debug, Default)]
pub struct RecentProjects {
    paths: Vec<PathBuf>,
}

impl RecentProjects {
    /// Load from the platform config location (empty if none).
    pub fn load() -> Self {
        match recent_projects_path() {
            Some(path) => Self::load_from(&path),
            None => Self::default(),
        }
    }

    pub fn load_from(path: &Path) -> Self {
        // Bounded intake: a huge crafted recents file must not stall
        // startup (whole-file read + stat per line before the cap).
        let Ok(meta) = std::fs::metadata(path) else {
            return Self::default();
        };
        if !meta.is_file() || meta.len() > 1024 * 1024 {
            return Self::default();
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut paths: Vec<PathBuf> = Vec::new();
        for line in text.lines().take(64) {
            if line.trim().is_empty() {
                continue;
            }
            let entry = unescape_path(line);
            if entry.is_dir() && !paths.contains(&entry) {
                paths.push(entry);
            }
            if paths.len() >= MAX_RECENT {
                break;
            }
        }
        Self { paths }
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Record a successfully opened project and persist the list.
    pub fn record(&mut self, path: &Path) {
        let file = recent_projects_path();
        self.record_to_file(path, file.as_deref());
    }

    fn record_to_file(&mut self, path: &Path, file: Option<&Path>) {
        self.paths.retain(|p| p != path);
        self.paths.insert(0, path.to_path_buf());
        self.paths.truncate(MAX_RECENT);
        if let Some(file) = file {
            let _ = self.save_to(file);
        }
    }

    pub fn remove(&mut self, path: &Path) {
        self.paths.retain(|p| p != path);
        if let Some(file) = recent_projects_path() {
            let _ = self.save_to(&file);
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        atomic_write(path, &render(&self.paths)).map_err(|e| e.to_string())
    }
}

/// Platform config directory file for the recents list.
pub fn recent_projects_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    if let Some(home) = env_nonempty("HOME") {
        return Some(
            PathBuf::from(home)
                .join("Library/Application Support/FluentEditor")
                .join(RECENT_FILE),
        );
    }
    #[cfg(target_os = "windows")]
    if let Some(appdata) = env_nonempty("APPDATA") {
        return Some(
            PathBuf::from(appdata)
                .join("FluentEditor")
                .join(RECENT_FILE),
        );
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = env_nonempty("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(xdg).join("fluent-editor").join(RECENT_FILE));
        }
        if let Some(home) = env_nonempty("HOME") {
            return Some(
                PathBuf::from(home)
                    .join(".config/fluent-editor")
                    .join(RECENT_FILE),
            );
        }
    }
    None
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn escape_path(path: &Path) -> String {
    let mut out = String::new();
    for ch in path.to_string_lossy().chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_path(text: &str) -> PathBuf {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    PathBuf::from(out)
}

fn render(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for path in paths {
        out.push_str(&escape_path(path));
        out.push('\n');
    }
    out
}

#[cfg(test)]
fn parse(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(unescape_path)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "fluent-editor-recent-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn render_parse_roundtrip_with_escapes() {
        let paths = vec![
            PathBuf::from("/tmp/weird\\name\nline"),
            PathBuf::from("/home/user/proj"),
        ];
        assert_eq!(parse(&render(&paths)), paths);
    }

    #[test]
    fn record_dedups_moves_to_front_and_truncates() {
        let root = temp_root("record");
        let file = root.join("recent-projects.txt");
        let mut recents = RecentProjects::default();
        let dirs: Vec<PathBuf> = (0..MAX_RECENT + 2)
            .map(|i| root.join(format!("p{i}")))
            .collect();
        for dir in &dirs {
            recents.record_to_file(dir, Some(&file));
        }
        assert_eq!(recents.paths.len(), MAX_RECENT);
        assert_eq!(recents.paths[0], dirs[MAX_RECENT + 1]);
        // Re-recording an existing entry moves it to the front.
        recents.record_to_file(&dirs[3], Some(&file));
        assert_eq!(recents.paths[0], dirs[3]);
        assert_eq!(
            parse(&std::fs::read_to_string(&file).unwrap()).len(),
            MAX_RECENT
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_filters_missing_folders_and_duplicates() {
        let root = temp_root("load");
        let existing = root.join("here");
        std::fs::create_dir_all(&existing).unwrap();
        let file = root.join("recent-projects.txt");
        std::fs::write(
            &file,
            format!(
                "{}\n{}\n{}\n",
                escape_path(&existing),
                escape_path(&root.join("gone")),
                escape_path(&existing)
            ),
        )
        .unwrap();
        let loaded = RecentProjects::load_from(&file);
        assert_eq!(loaded.paths(), &[existing]);
        assert!(
            RecentProjects::load_from(&root.join("absent.txt"))
                .paths
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
