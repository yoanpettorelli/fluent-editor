//! Remote layout discovery from a tree listing.
//!
//! Given the `.ftl` paths of a repository (or of a manually chosen
//! directory inside it), find the locales container, the locales,
//! and a source-locale suggestion. Pure functions over path lists —
//! the transport layer supplies the entries.

use std::collections::{BTreeMap, BTreeSet};

use super::config::{CONTAINER_CANDIDATES, join_slash};
use super::manifest::RemoteEntry;
use super::{GithubResult, invalid};

/// A discovered layout in repository coordinates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredLayout {
    /// Repository directory the project root maps to (`""` = root).
    pub directory: String,
    /// Locales container relative to `directory`
    /// (`"locales"`, or `""` for root-level locales / single locale).
    pub locales_root_rel: String,
    pub single_locale: bool,
    /// Locale codes found, sorted.
    pub locales: Vec<String>,
    /// Catalog paths relative to their locale directory, sorted.
    pub catalogs: Vec<String>,
    /// Heuristic source locale (user may override).
    pub source_suggestion: String,
}

fn ftl_paths<'a>(entries: &'a [RemoteEntry], prefix: &str) -> Vec<&'a str> {
    entries
        .iter()
        .filter(|e| e.kind == "blob" && e.path.ends_with(".ftl"))
        .filter_map(|e| {
            if prefix.is_empty() {
                Some(e.path.as_str())
            } else {
                e.path.strip_prefix(&format!("{prefix}/"))
            }
        })
        .collect()
}

/// Layout under a known directory, with an optional forced locales
/// root (`Some("locales")`, `Some("")`, or single-locale when the
/// scoped paths are files directly at this level).
fn layout_in_dir(
    entries: &[RemoteEntry],
    directory: &str,
    forced_root: Option<&str>,
) -> Option<DiscoveredLayout> {
    let scoped = ftl_paths(entries, directory);
    if scoped.is_empty() {
        return None;
    }
    let force_single = forced_root == Some("\u{1}single");
    let root_rel: String = match forced_root {
        Some("\u{1}single") => String::new(),
        Some(r) => r.to_string(),
        None => CONTAINER_CANDIDATES
            .iter()
            .find(|c| scoped.iter().any(|p| p.starts_with(&format!("{c}/"))))
            .map(|c| (*c).to_string())
            .unwrap_or_default(),
    };
    let under_root: Vec<&str> = scoped
        .iter()
        .filter_map(|p| {
            if root_rel.is_empty() {
                Some(*p)
            } else {
                p.strip_prefix(&format!("{root_rel}/"))
            }
        })
        .collect();
    if under_root.is_empty() {
        return None;
    }
    let max_depth = under_root
        .iter()
        .map(|p| p.matches('/').count())
        .max()
        .unwrap_or(0);
    // A file directly under the root cannot belong to a
    // locale-directory layout: the directory itself is the locale.
    let has_top_level_file = under_root.iter().any(|p| !p.contains('/'));
    let single = (forced_root.is_none() && has_top_level_file) || force_single;
    let _ = max_depth;
    let (single_locale, locales, catalogs) = if single {
        let locale = directory
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("locale")
            .to_string();
        let catalogs: Vec<String> = under_root.iter().map(|s| (*s).to_string()).collect();
        (true, vec![locale], catalogs)
    } else {
        let mut locales: BTreeSet<String> = BTreeSet::new();
        let mut catalogs: BTreeSet<String> = BTreeSet::new();
        for p in &under_root {
            if let Some((locale, catalog)) = p.split_once('/')
                && !locale.is_empty()
                && !catalog.is_empty()
            {
                locales.insert(locale.to_string());
                catalogs.insert(catalog.to_string());
            }
        }
        if locales.is_empty() {
            return None;
        }
        (
            false,
            locales.into_iter().collect(),
            catalogs.into_iter().collect(),
        )
    };
    let locales_vec = locales.clone();
    Some(DiscoveredLayout {
        directory: directory.to_string(),
        locales_root_rel: if single_locale {
            String::new()
        } else {
            root_rel
        },
        single_locale,
        source_suggestion: suggest_source_locale(&locales_vec),
        locales,
        catalogs,
    })
}

/// Discover the layout. `manual_directory` restricts the search to
/// that repository directory; `manual_root` forces the locales
/// container relative to it. With neither, the whole tree is
/// searched and the best-scoring candidate wins.
pub fn discover(
    entries: &[RemoteEntry],
    manual_directory: Option<&str>,
    manual_root: Option<&str>,
) -> GithubResult<DiscoveredLayout> {
    if let Some(dir) = manual_directory {
        return layout_in_dir(entries, dir, manual_root).ok_or_else(|| {
            invalid(format!(
                "no Fluent catalogs (.ftl files) found under “{dir}” in this repository"
            ))
        });
    }
    if let Some(root) = manual_root {
        return layout_in_dir(entries, "", Some(root)).ok_or_else(|| {
            invalid("no Fluent catalogs found under the selected locales directory")
        });
    }

    // Auto: generate candidates (containers at any depth, locale
    // directories at any depth, and single-locale folders), score
    // by catalog count, then locale count, then shallowness.
    // Each candidate evaluation rescans the entry list, so budgets
    // bound the work on crafted mega-trees: oversized trees must set
    // the directory manually, and only the first 256 distinct
    // candidates (tree order) are scored.
    if entries.len() > 200_000 {
        return Err(invalid(
            "repository tree is too large for auto-discovery; set the directory manually in Connect",
        ));
    }
    let mut candidates: BTreeMap<(String, String, bool), DiscoveredLayout> = BTreeMap::new();
    let mut evaluations = 0usize;
    let add = |directory: &str,
               root: Option<&str>,
               single: bool,
               map: &mut BTreeMap<(String, String, bool), DiscoveredLayout>,
               evaluations: &mut usize| {
        let key = (
            directory.to_string(),
            root.unwrap_or("\u{1}single").to_string(),
            single,
        );
        if map.contains_key(&key) || *evaluations >= 256 {
            return;
        }
        *evaluations += 1;
        let forced = if single { Some("\u{1}single") } else { root };
        if let Some(layout) = layout_in_dir(entries, directory, forced) {
            map.insert(key, layout);
        }
    };
    for entry in entries {
        if entry.kind != "blob" || !entry.path.ends_with(".ftl") {
            continue;
        }
        let comps: Vec<&str> = entry.path.split('/').collect();
        for (idx, comp) in comps.iter().enumerate() {
            if CONTAINER_CANDIDATES.contains(comp)
                && idx + 2 < comps.len() + 1
                && comps.len() > idx + 2
            {
                let directory = comps[..idx].join("/");
                add(
                    &directory,
                    Some(comp),
                    false,
                    &mut candidates,
                    &mut evaluations,
                );
            }
            // Locale directories: every ancestor as project root.
            if idx + 1 < comps.len() {
                let directory = comps[..idx].join("/");
                add(
                    &directory,
                    Some(""),
                    false,
                    &mut candidates,
                    &mut evaluations,
                );
            }
        }
        if comps.len() >= 2 {
            let directory = comps[..comps.len() - 1].join("/");
            add(&directory, None, true, &mut candidates, &mut evaluations);
        } else {
            add("", None, true, &mut candidates, &mut evaluations);
        }
    }
    candidates
        .into_values()
        .max_by(|a, b| {
            let score = |l: &DiscoveredLayout| {
                let container_bonus =
                    usize::from(CONTAINER_CANDIDATES.contains(&l.locales_root_rel.as_str()));
                (
                    l.catalogs.len() * l.locales.len().max(1),
                    container_bonus,
                    l.locales.len(),
                    l.catalogs.len(),
                    std::cmp::Reverse(l.directory.matches('/').count()),
                    std::cmp::Reverse(l.directory.clone()),
                    std::cmp::Reverse(l.locales_root_rel.clone()),
                )
            };
            score(a).cmp(&score(b))
        })
        .ok_or_else(|| invalid("no Fluent catalogs (.ftl files) found in this repository"))
}

/// Source-locale heuristic, mirroring `project::pick_source_locale`.
pub fn suggest_source_locale(locales: &[String]) -> String {
    for preferred in ["en-US", "en"] {
        if let Some(code) = locales.iter().find(|c| c.eq_ignore_ascii_case(preferred)) {
            return code.clone();
        }
    }
    if let Some(code) = locales.iter().find(|c| {
        let lower = c.to_ascii_lowercase();
        lower.starts_with("en-") || lower.starts_with("en_")
    }) {
        return code.clone();
    }
    locales.first().cloned().unwrap_or_default()
}

/// Resolve the effective source locale: the manual choice when set
/// (error when it is not among the discovered locales), else the
/// suggestion.
pub fn resolve_source_locale(
    manual: Option<&str>,
    layout: &DiscoveredLayout,
) -> GithubResult<String> {
    match manual {
        Some(code) => {
            if layout.locales.iter().any(|l| l == code) {
                Ok(code.to_string())
            } else {
                Err(invalid(format!(
                    "source language “{code}” is not one of the discovered languages: {}",
                    layout.locales.join(", ")
                )))
            }
        }
        None => Ok(layout.source_suggestion.clone()),
    }
}

pub fn join_catalog(
    directory: &str,
    layout: &DiscoveredLayout,
    locale: &str,
    catalog: &str,
) -> String {
    let mut path = directory.to_string();
    if !layout.locales_root_rel.is_empty() {
        path = join_slash(&path, &layout.locales_root_rel);
    }
    if !layout.single_locale {
        path = join_slash(&path, locale);
    }
    join_slash(&path, catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(paths: &[&str]) -> Vec<RemoteEntry> {
        paths
            .iter()
            .map(|p| RemoteEntry {
                path: (*p).to_string(),
                sha: "x".into(),
                size: 1,
                mode: "100644".into(),
                kind: "blob".into(),
            })
            .collect()
    }

    #[test]
    fn discovers_container_layout() {
        let e = entries(&[
            "apps/web/locales/en-US/app.ftl",
            "apps/web/locales/fr/app.ftl",
            "apps/web/locales/fr/browser/menu.ftl",
            "apps/web/src/main.rs",
        ]);
        let layout = discover(&e, None, None).unwrap();
        assert_eq!(layout.directory, "apps/web");
        assert_eq!(layout.locales_root_rel, "locales");
        assert!(!layout.single_locale);
        assert_eq!(layout.locales, vec!["en-US", "fr"]);
        assert_eq!(layout.catalogs, vec!["app.ftl", "browser/menu.ftl"]);
        assert_eq!(layout.source_suggestion, "en-US");
    }

    #[test]
    fn discovers_root_locales_and_manual_directory() {
        let e = entries(&["en/app.ftl", "de/app.ftl"]);
        let layout = discover(&e, None, None).unwrap();
        assert_eq!(layout.directory, "");
        assert_eq!(layout.locales_root_rel, "");
        assert_eq!(resolve_source_locale(None, &layout).unwrap(), "en");
        assert_eq!(resolve_source_locale(Some("de"), &layout).unwrap(), "de");
        assert!(resolve_source_locale(Some("xx"), &layout).is_err());

        let e2 = entries(&["x/locales/en/app.ftl", "y/locales/fr/app.ftl"]);
        let manual = discover(&e2, Some("y"), None).unwrap();
        assert_eq!(manual.directory, "y");
        assert_eq!(manual.locales, vec!["fr"]);
    }

    #[test]
    fn discovers_single_locale_folder() {
        let e = entries(&["i18n/fr/app.ftl", "i18n/fr/menu.ftl"]);
        let layout = discover(&e, Some("i18n/fr"), None).unwrap();
        assert!(layout.single_locale);
        assert_eq!(layout.locales, vec!["fr"]);
    }

    #[test]
    fn no_catalogs_is_an_error_not_a_panic() {
        assert!(discover(&entries(&["README.md"]), None, None).is_err());
        assert!(discover(&[], Some("apps"), None).is_err());
    }
}
