//! Entry-level three-way merge for catalogs and approvals.
//!
//! Catalogs merge per `(EntryKey, PatternPart)` on canonical
//! pattern text, then render onto the remote text through the
//! existing surgical renderer — its verification is the safety
//! net. Approvals merge per message id over stored hashes;
//! records are never adjusted to match merged text.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::catalog::{
    AstEntry, CatalogFile, EntryKey, PatternPart, entry_comment, entry_parts, pattern_to_text,
    render_file,
};
use crate::metadata::ApprovalRecord;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeConflict {
    pub repo_path: String,
    /// Entry key display form, when the conflict is inside an entry.
    pub entry_key: Option<String>,
    /// Pattern part label (`value`, `.title`, `comment`), if any.
    pub part: Option<String>,
    pub base: String,
    pub local: String,
    pub remote: String,
    pub message: String,
}

fn conflict(
    path: &str,
    key: Option<&EntryKey>,
    part: Option<&str>,
    base: &str,
    local: &str,
    remote: &str,
    message: impl Into<String>,
) -> MergeConflict {
    MergeConflict {
        repo_path: path.to_string(),
        entry_key: key.map(|k| k.to_string()),
        part: part.map(str::to_string),
        base: base.to_string(),
        local: local.to_string(),
        remote: remote.to_string(),
        message: message.into(),
    }
}

fn parts_map(entry: Option<&AstEntry>) -> BTreeMap<PatternPart, String> {
    entry
        .map(|e| {
            entry_parts(e)
                .into_iter()
                .map(|(part, pattern)| (part, pattern_to_text(pattern)))
                .collect()
        })
        .unwrap_or_default()
}

fn entry_map(file: &CatalogFile) -> BTreeMap<EntryKey, AstEntry> {
    file.entries()
        .into_iter()
        .map(|e| (e.key, e.entry.clone()))
        .collect()
}

/// Triple-merge one `.ftl` text. `Ok` is the merged file text
/// (possibly equal to one side); `Err` lists every conflict found.
pub fn merge_ftl(
    repo_path: &str,
    base: &str,
    local: &str,
    remote: &str,
) -> Result<String, Vec<MergeConflict>> {
    let parse = |text: &str| {
        CatalogFile::parse_text(PathBuf::from(repo_path), PathBuf::from(repo_path), text)
    };
    let base_file = parse(base);
    let local_file = parse(local);
    let mut merged_file = parse(remote);

    let base_entries = entry_map(&base_file);
    let local_entries = entry_map(&local_file);
    let remote_entries = entry_map(&merged_file);

    // Raw-segment guard: both sides changed non-entry lines
    // (comments/junk/formatting) differently from base.
    let base_raw = crate::catalog::render::raw_lines_outside_entries(base);
    let local_raw = crate::catalog::render::raw_lines_outside_entries(local);
    let remote_raw = crate::catalog::render::raw_lines_outside_entries(remote);
    let mut conflicts = Vec::new();
    if local_raw != base_raw && remote_raw != base_raw && local_raw != remote_raw {
        conflicts.push(conflict(
            repo_path,
            None,
            None,
            &base_raw.join("\n"),
            &local_raw.join("\n"),
            &remote_raw.join("\n"),
            "formatting or comments outside entries changed on both sides",
        ));
    } else if local_raw != base_raw && remote_raw == base_raw && local_raw != remote_raw {
        // The merged text is rendered onto the *remote* substrate, so a
        // local-only change to standalone comments/Junk/formatting
        // outside entries would silently vanish. Conflict instead of
        // losing it (entry-attached comments are merged per-entry below
        // and excluded from this comparison).
        conflicts.push(conflict(
            repo_path,
            None,
            None,
            &base_raw.join("\n"),
            &local_raw.join("\n"),
            &remote_raw.join("\n"),
            "formatting or comments outside entries changed locally and would be lost in the merge",
        ));
    }

    let mut keys: BTreeSet<EntryKey> = BTreeSet::new();
    keys.extend(base_entries.keys().cloned());
    keys.extend(local_entries.keys().cloned());
    keys.extend(remote_entries.keys().cloned());

    // Merged key order: remote order first, then local-only keys in
    // local order, then base-only keys (all deleted) at the end.
    let mut merged_order: Vec<EntryKey> = Vec::new();
    for key in merged_file.entry_keys() {
        if !merged_order.contains(&key) {
            merged_order.push(key);
        }
    }
    for key in local_file.entry_keys() {
        if !merged_order.contains(&key) {
            merged_order.push(key);
        }
    }
    for key in base_file.entry_keys() {
        if !merged_order.contains(&key) {
            merged_order.push(key);
        }
    }

    let mut chosen_parts: BTreeMap<EntryKey, BTreeMap<PatternPart, Option<String>>> =
        BTreeMap::new();
    let mut chosen_comments: BTreeMap<EntryKey, Option<String>> = BTreeMap::new();

    for key in &keys {
        let b = parts_map(base_entries.get(key));
        let l = parts_map(local_entries.get(key));
        let r = parts_map(remote_entries.get(key));

        // Comment triple-merge.
        let bc = base_entries.get(key).and_then(entry_comment);
        let lc = local_entries.get(key).and_then(entry_comment);
        let rc = remote_entries.get(key).and_then(entry_comment);
        let chosen_comment = if lc == rc {
            lc.clone()
        } else if bc == lc {
            rc.clone()
        } else if bc == rc {
            lc.clone()
        } else {
            conflicts.push(conflict(
                repo_path,
                Some(key),
                Some("comment"),
                bc.as_deref().unwrap_or("<absent>"),
                lc.as_deref().unwrap_or("<absent>"),
                rc.as_deref().unwrap_or("<absent>"),
                "entry comment changed on both sides",
            ));
            rc.clone()
        };
        chosen_comments.insert(key.clone(), chosen_comment);

        let mut parts: BTreeSet<PatternPart> = BTreeSet::new();
        parts.extend(b.keys().cloned());
        parts.extend(l.keys().cloned());
        parts.extend(r.keys().cloned());
        let mut chosen: BTreeMap<PatternPart, Option<String>> = BTreeMap::new();
        for part in parts {
            let bv = b.get(&part);
            let lv = l.get(&part);
            let rv = r.get(&part);
            let pick = if lv == rv {
                lv
            } else if bv == lv {
                rv
            } else if bv == rv {
                lv
            } else {
                conflicts.push(conflict(
                    repo_path,
                    Some(key),
                    Some(&part.label()),
                    bv.map(String::as_str).unwrap_or("<absent>"),
                    lv.map(String::as_str).unwrap_or("<absent>"),
                    rv.map(String::as_str).unwrap_or("<absent>"),
                    "text changed on both sides",
                ));
                rv
            };
            chosen.insert(part, pick.cloned());
        }
        chosen_parts.insert(key.clone(), chosen);
    }

    if !conflicts.is_empty() {
        return Err(conflicts);
    }

    // Apply merged parts onto the remote substrate.
    for key in &merged_order {
        let Some(desired) = chosen_parts.get(key) else {
            continue;
        };
        let has_desired_entry = desired.values().any(|v| v.is_some());
        let reference_entry = merged_file
            .get_entry(key)
            .cloned()
            .or_else(|| local_entries.get(key).cloned())
            .or_else(|| remote_entries.get(key).cloned())
            .or_else(|| base_entries.get(key).cloned());
        let reference_parts = parts_map(reference_entry.as_ref());
        let mut diffs: Vec<(PatternPart, String)> = Vec::new();
        let mut all_parts: BTreeSet<PatternPart> = BTreeSet::new();
        all_parts.extend(desired.keys().cloned());
        all_parts.extend(reference_parts.keys().cloned());
        for part in all_parts {
            let want = desired.get(&part).cloned().flatten();
            let have = reference_parts.get(&part).cloned();
            if want != have {
                diffs.push((part, want.unwrap_or_default()));
            }
        }
        if diffs.is_empty() && !has_desired_entry {
            continue;
        }
        let needs_apply =
            !diffs.is_empty() || (has_desired_entry && merged_file.get_entry(key).is_none());
        if needs_apply
            && let Err(message) = merged_file.apply_pattern_texts_from(
                reference_entry.as_ref(),
                &merged_order,
                key,
                &diffs,
            )
        {
            // Entry deletion via empty parts is handled by
            // apply_pattern_texts_from; a failure here (e.g. a
            // term losing its value) is a merge conflict.
            return Err(vec![conflict(
                repo_path,
                Some(key),
                None,
                "",
                "",
                "",
                format!("could not apply merged entry: {message}"),
            )]);
        }
        // Comment from the chosen side.
        if let Some(want_comment) = chosen_comments.get(key) {
            set_entry_comment(&mut merged_file, key, want_comment.clone());
        }
        if !has_desired_entry && merged_file.get_entry(key).is_some() {
            // Ensure a fully-deleted entry is gone (apply with all
            // parts empty should have removed it; be explicit).
            let clear: Vec<(PatternPart, String)> = parts_map(merged_file.get_entry(key))
                .keys()
                .map(|p| (p.clone(), String::new()))
                .collect();
            let _ = merged_file.apply_pattern_texts_from(None, &merged_order, key, &clear);
        }
    }

    render_file(&merged_file).map_err(|e| {
        vec![conflict(
            repo_path,
            None,
            None,
            "",
            "",
            "",
            format!("merged result failed verification: {e}"),
        )]
    })
}

fn set_entry_comment(file: &mut CatalogFile, key: &EntryKey, comment: Option<String>) {
    use fluent_syntax::ast;
    let lines: Option<Vec<String>> = comment.map(|c| c.lines().map(str::to_string).collect());
    let mut changed = false;
    for entry in &mut file.resource.body {
        match entry {
            ast::Entry::Message(m) if EntryKey::message(m.id.name.clone()) == *key => {
                let new = lines.clone().map(|content| ast::Comment { content });
                if m.comment != new {
                    m.comment = new;
                    changed = true;
                }
            }
            ast::Entry::Term(t) if EntryKey::term(t.id.name.clone()) == *key => {
                let new = lines.clone().map(|content| ast::Comment { content });
                if t.comment != new {
                    t.comment = new;
                    changed = true;
                }
            }
            _ => {}
        }
    }
    if changed {
        // Without the modified mark the renderer would copy the loaded
        // raw comment lines verbatim and drop the merged comment.
        file.note_entry_comment_changed(key);
    }
}

/// Strict approvals parse for sync: malformed documents are a
/// conflict, never silently dropped records.
fn parse_approvals_strict(
    repo_path: &str,
    text: Option<&str>,
) -> Result<BTreeMap<String, ApprovalRecord>, Vec<MergeConflict>> {
    let err = |message: String| vec![conflict(repo_path, None, None, "", "", "", message)];
    let Some(text) = text else {
        return Ok(BTreeMap::new());
    };
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| err(format!("approvals file is not valid JSON: {e}")))?;
    if value.get("version").and_then(|v| v.as_u64())
        != Some(crate::metadata::APPROVALS_FORMAT_VERSION)
    {
        return Err(err(
            "approvals file has an unsupported schema version".into()
        ));
    }
    let Some(approvals) = value.get("approvals").and_then(|a| a.as_object()) else {
        return Err(err("approvals file has no approvals object".into()));
    };
    let mut out = BTreeMap::new();
    for (id, record) in approvals {
        let (Some(source), Some(translation)) = (
            record.get("source_hash").and_then(|v| v.as_str()),
            record.get("translation_hash").and_then(|v| v.as_str()),
        ) else {
            return Err(err(format!("approval for {id} is malformed")));
        };
        let (Ok(source_hash), Ok(target_hash)) = (
            u64::from_str_radix(source, 16),
            u64::from_str_radix(translation, 16),
        ) else {
            return Err(err(format!("approval for {id} has invalid hashes")));
        };
        out.insert(
            id.clone(),
            ApprovalRecord {
                target_hash,
                source_hash,
            },
        );
    }
    Ok(out)
}

/// Triple-merge approvals JSON. An empty result is returned as an
/// empty string, signalling "the file should not exist".
#[allow(clippy::too_many_arguments)]
pub fn merge_approvals(
    repo_path: &str,
    base: Option<&str>,
    local: Option<&str>,
    remote: Option<&str>,
    locale: &str,
    catalog_rel: &str,
    source_locale: &str,
) -> Result<String, Vec<MergeConflict>> {
    let b = parse_approvals_strict(repo_path, base)?;
    let l = parse_approvals_strict(repo_path, local)?;
    let r = parse_approvals_strict(repo_path, remote)?;
    let mut ids: BTreeSet<String> = BTreeSet::new();
    ids.extend(b.keys().cloned());
    ids.extend(l.keys().cloned());
    ids.extend(r.keys().cloned());
    let mut merged = BTreeMap::new();
    let mut conflicts = Vec::new();
    for id in ids {
        let bv = b.get(&id);
        let lv = l.get(&id);
        let rv = r.get(&id);
        let pick = if lv == rv {
            lv
        } else if bv == lv {
            rv
        } else if bv == rv {
            lv
        } else {
            let show = |v: Option<&ApprovalRecord>| match v {
                Some(rec) => format!(
                    "source {} / translation {}",
                    format_args!("{:016x}", rec.source_hash),
                    format_args!("{:016x}", rec.target_hash)
                ),
                None => "<absent>".to_string(),
            };
            conflicts.push(merge_conflict_approvals(
                repo_path,
                &id,
                &show(bv),
                &show(lv),
                &show(rv),
            ));
            rv
        };
        if let Some(record) = pick {
            merged.insert(id, *record);
        }
    }
    if !conflicts.is_empty() {
        return Err(conflicts);
    }
    if merged.is_empty() {
        return Ok(String::new());
    }
    Ok(crate::metadata::render_approvals_json(
        locale,
        std::path::Path::new(catalog_rel),
        source_locale,
        &merged,
    ))
}

fn merge_conflict_approvals(
    repo_path: &str,
    id: &str,
    base: &str,
    local: &str,
    remote: &str,
) -> MergeConflict {
    MergeConflict {
        repo_path: repo_path.to_string(),
        entry_key: Some(id.to_string()),
        part: None,
        base: base.to_string(),
        local: local.to_string(),
        remote: remote.to_string(),
        message: "approval changed on both sides".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disjoint_entry_edits_merge() {
        let base = "a = A\nb = B\nc = C\n";
        let local = "a = A local\nb = B\nc = C\n";
        let remote = "a = A\nb = B remote\nc = C\n";
        let merged = merge_ftl("locales/fr/app.ftl", base, local, remote).unwrap();
        assert!(merged.contains("a = A local"), "{merged}");
        assert!(merged.contains("b = B remote"), "{merged}");
        assert!(merged.contains("c = C"), "{merged}");
    }

    #[test]
    fn same_part_divergent_edits_conflict_with_triples() {
        let conflicts = merge_ftl(
            "locales/fr/app.ftl",
            "a = A\n",
            "a = Local\n",
            "a = Remote\n",
        )
        .unwrap_err();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].entry_key.as_deref(), Some("a"));
        assert_eq!(conflicts[0].part.as_deref(), Some("value"));
        assert_eq!(conflicts[0].base, "A");
        assert_eq!(conflicts[0].local, "Local");
        assert_eq!(conflicts[0].remote, "Remote");
    }

    #[test]
    fn identical_change_on_both_sides_merges() {
        let merged = merge_ftl("x/fr/app.ftl", "a = A\n", "a = Same\n", "a = Same\n").unwrap();
        assert!(merged.contains("a = Same"));
    }

    #[test]
    fn new_entry_from_one_side_merges() {
        let merged = merge_ftl(
            "locales/fr/app.ftl",
            "a = A\n",
            "a = A\nb = Bee\n",
            "a = A2\n",
        )
        .unwrap();
        assert!(merged.contains("a = A2"), "{merged}");
        assert!(merged.contains("b = Bee"), "{merged}");
    }

    #[test]
    fn local_only_standalone_comment_change_conflicts_instead_of_vanishing() {
        // A header (standalone) comment changed only locally would be
        // lost when rendering onto the remote substrate — conflict.
        let base = "### Header\n\na = A\n";
        let local = "### New header\n\na = A\n";
        let remote = "### Header\n\na = A remote\n";
        let conflicts = merge_ftl("locales/fr/app.ftl", base, local, remote).unwrap_err();
        assert!(
            conflicts
                .iter()
                .any(|c| c.message.contains("would be lost")),
            "{conflicts:?}"
        );
    }

    #[test]
    fn entry_comment_from_one_side_merges() {
        let base = "# Old comment\na = A\nb = B\n";
        let local = "# New comment\na = A\nb = B\n";
        let remote = "# Old comment\na = A remote\nb = B\n";
        let merged = merge_ftl("locales/fr/app.ftl", base, local, remote).unwrap();
        assert!(merged.contains("# New comment"), "{merged}");
        assert!(merged.contains("a = A remote"), "{merged}");
        assert!(!merged.contains("# Old"), "{merged}");
    }

    #[test]
    fn approvals_merge_and_conflict() {
        let record = |s: u64, t: u64| ApprovalRecord {
            target_hash: t,
            source_hash: s,
        };
        let render = |map: &BTreeMap<String, ApprovalRecord>| {
            crate::metadata::render_approvals_json(
                "fr",
                std::path::Path::new("app.ftl"),
                "en-US",
                map,
            )
        };
        let base = render(&BTreeMap::from([("a".into(), record(1, 1))]));
        let local = render(&BTreeMap::from([
            ("a".into(), record(1, 1)),
            ("b".into(), record(2, 2)),
        ]));
        let remote = render(&BTreeMap::from([("a".into(), record(9, 9))]));
        let merged = merge_approvals(
            "locales/fr/app.approvals.json",
            Some(&base),
            Some(&local),
            Some(&remote),
            "fr",
            "app.ftl",
            "en-US",
        )
        .unwrap();
        assert!(merged.contains("\"a\""), "{merged}");
        assert!(merged.contains("\"b\""), "{merged}");

        let local2 = render(&BTreeMap::from([("a".into(), record(5, 5))]));
        let conflicts = merge_approvals(
            "locales/fr/app.approvals.json",
            Some(&base),
            Some(&local2),
            Some(&remote),
            "fr",
            "app.ftl",
            "en-US",
        )
        .unwrap_err();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].entry_key.as_deref(), Some("a"));
    }
}
