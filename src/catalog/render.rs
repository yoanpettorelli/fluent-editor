//! Surgical rendering of a modified [`CatalogFile`] back to text.
//!
//! Instead of re-serializing the whole AST (which would normalize all
//! formatting and drop `Junk` entries), the original text is segmented
//! into entry chunks and raw (comment/blank/junk) lines. Only modified
//! entries are replaced, inserted entries are spliced in at the correct
//! source-order position, and every other byte is copied verbatim.
//!
//! Safety net: the rendered text is re-parsed and compared against the
//! working AST (entry order, per-part pattern text, junk contents, error
//! count). If anything does not match, rendering fails and the caller
//! must refuse to write — a segmentation mistake can never corrupt a file.

use std::collections::HashMap;
use std::fmt;

use fluent_syntax::ast;

use crate::catalog::model::{
    CatalogFile, EntryKey, entry_comment, entry_key, entry_parts, pattern_to_text, serialize_entry,
};

#[derive(Debug)]
pub enum RenderError {
    /// Original text could not be segmented in line with the parsed AST.
    Misaligned(String),
    /// Rendered text did not re-parse to the working AST; refuse to write.
    VerificationFailed(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::Misaligned(msg) => write!(f, "Cannot safely edit this file: {msg}"),
            RenderError::VerificationFailed(msg) => {
                write!(f, "Refusing to save, verification failed: {msg}")
            }
        }
    }
}

impl std::error::Error for RenderError {}

/// Render `file` to the exact text that should be written to disk.
pub fn render_file(file: &CatalogFile) -> Result<String, RenderError> {
    let text = if file.original_text.is_empty() {
        // Brand-new file (or a previously empty one): serialize the AST.
        // Scaffolded files carry the source text as their substrate, so
        // they take the surgical path and keep Junk/comments verbatim.
        let text = fluent_syntax::serializer::serialize(&file.resource);
        verify(file, &text)?;
        text
    } else {
        render_surgical(file)?
    };
    // The BOM is stripped from the working text (the segmenter cannot
    // see it) but preserved in the written file.
    Ok(if file.had_bom && !text.starts_with('\u{feff}') {
        format!("\u{feff}{text}")
    } else {
        text
    })
}

#[derive(Clone, Debug)]
enum Segment {
    Blank {
        start: usize,
        end: usize,
    },
    Raw {
        start: usize,
        end: usize,
    },
    Entry {
        start: usize,
        end: usize,
        key: EntryKey,
    },
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

fn is_indented(line: &str) -> bool {
    line.starts_with(' ') || line.starts_with('\t')
}

/// Identifier at column 0 followed by `=` => entry start line.
/// Junk lines such as `g@rbage = nope` fail the identifier check.
fn entry_start_key(line: &str) -> Option<EntryKey> {
    if line.starts_with(|c: char| c.is_whitespace()) {
        return None;
    }
    let (is_term, rest) = match line.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let eq = rest.find('=')?;
    let id = rest[..eq].trim();
    let valid = !id.is_empty()
        && id.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        return None;
    }
    if is_term {
        Some(EntryKey::term(id.to_string()))
    } else {
        Some(EntryKey::message(id.to_string()))
    }
}

fn is_select_variant_or_close(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('[') || t.starts_with("*[") || t.starts_with('}')
}

/// Net `{`/`}` delta of a line, ignoring escaped braces and string
/// literals inside placeables (string state resets each line because
/// Fluent string literals cannot span lines).
fn brace_delta(line: &str, depth_before: i32) -> i32 {
    let mut delta: i32 = 0;
    let mut in_string = false;
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' if depth_before + delta > 0 => in_string = !in_string,
            '{' if !in_string => delta += 1,
            '}' if !in_string => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn segment_text(text: &str) -> (Vec<String>, bool) {
    // Always split on '\n' (stripping a trailing '\r' per line): picking
    // one separator for the whole file embedded lone-LF lines inside
    // "lines" of mixed-ending files and misaligned every edit there.
    // The output newline style is chosen separately by majority vote.
    let ends_with_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    if ends_with_newline {
        lines.pop();
    }
    (lines, ends_with_newline)
}

/// Majority line ending of `text` (`\r\n` only if CRLF is at least half).
fn dominant_newline(text: &str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let lone_lf = text.matches('\n').count() - crlf;
    if crlf > 0 && crlf >= lone_lf {
        "\r\n"
    } else {
        "\n"
    }
}

fn segment_lines(lines: &[String]) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut i = 0;
    let n = lines.len();
    // First non-blank line at or after each index, computed once: the
    // blank-run lookahead inside entries is then O(1) per blank line
    // instead of rescanning the rest of the run for every one (O(k²)).
    let next_nonblank: Vec<usize> = {
        let mut v = vec![n; n + 1];
        let mut next = n;
        for idx in (0..n).rev() {
            if !is_blank(&lines[idx]) {
                next = idx;
            }
            v[idx] = next;
        }
        v
    };
    while i < n {
        let line = &lines[i];
        if is_blank(line) {
            segments.push(Segment::Blank {
                start: i,
                end: i + 1,
            });
            i += 1;
            continue;
        }
        if let Some(key) = entry_start_key(line) {
            let start = i;
            let mut depth = brace_delta(line, 0);
            i += 1;
            while i < n {
                let next = &lines[i];
                if is_blank(next) {
                    // A blank line belongs to the pattern only if the
                    // pattern continues (indented line or open select).
                    let j = next_nonblank[i];
                    let continues = j < n
                        && (is_indented(&lines[j])
                            || (depth > 0 && is_select_variant_or_close(&lines[j])));
                    if continues {
                        depth += brace_delta(next, depth);
                        i += 1;
                        continue;
                    }
                    break;
                }
                if is_indented(next) || (depth > 0 && is_select_variant_or_close(next)) {
                    depth += brace_delta(next, depth);
                    i += 1;
                    continue;
                }
                break;
            }
            segments.push(Segment::Entry { start, end: i, key });
            continue;
        }
        segments.push(Segment::Raw {
            start: i,
            end: i + 1,
        });
        i += 1;
    }
    segments
}

/// Lines of `text` that lie outside any entry segment (blank lines,
/// standalone comments, junk, headers), in order — excluding the
/// comment lines attached to an entry, which the merge handles
/// per-entry. Used by GitHub sync's three-way merge guard: merging
/// entry contents onto one substrate must never silently drop the
/// other side's non-entry lines.
#[cfg(feature = "github")]
pub(crate) fn raw_lines_outside_entries(text: &str) -> Vec<String> {
    let (lines, _) = segment_text(text);
    let segments = segment_lines(&lines);
    let mut excluded = vec![false; lines.len()];
    for (idx, segment) in segments.iter().enumerate() {
        if let Segment::Entry { start, end, .. } = segment {
            for flag in excluded.iter_mut().take(*end).skip(*start) {
                *flag = true;
            }
            // Attached comment lines: contiguous Raw segments directly
            // above the entry whose lines all start with '#'.
            let mut cur = idx;
            let mut cur_start = *start;
            while cur > 0 {
                match &segments[cur - 1] {
                    Segment::Raw { start: s, end: e }
                        if *e == cur_start && lines[*s..*e].iter().all(|l| l.starts_with('#')) =>
                    {
                        for flag in excluded.iter_mut().take(*e).skip(*s) {
                            *flag = true;
                        }
                        cur_start = *s;
                        cur -= 1;
                    }
                    _ => break,
                }
            }
        }
    }
    lines
        .into_iter()
        .zip(excluded)
        .filter_map(|(line, inside)| if inside { None } else { Some(line) })
        .collect()
}

fn render_surgical(file: &CatalogFile) -> Result<String, RenderError> {
    let newline = dominant_newline(&file.original_text);
    let (lines, ends_with_newline) = segment_text(&file.original_text);
    let segments = segment_lines(&lines);

    let segment_keys: Vec<EntryKey> = segments
        .iter()
        .filter_map(|s| match s {
            Segment::Entry { key, .. } => Some(key.clone()),
            _ => None,
        })
        .collect();
    if segment_keys != file.loaded_keys() {
        return Err(RenderError::Misaligned(format!(
            "entry layout in {} does not match the parsed structure (parsed {:?}, found {:?}). \
             Fix the file manually or open it in a text editor to normalize it, then try again.",
            file.path.display(),
            file.loaded_keys(),
            segment_keys
        )));
    }

    // Work out insertion blocks for entries that are new to this file.
    let current_keys = file.entry_keys();
    let mut insertions: HashMap<usize, Vec<Vec<String>>> = HashMap::new();
    let mut eof_blocks: Vec<Vec<String>> = Vec::new();
    // Iterate new entries in working-AST order, not modified-set order:
    // the set sorts by id, which would append/splice multiple inserted
    // entries out of order (and then fail verification).
    let new_keys: Vec<EntryKey> = current_keys
        .iter()
        .filter(|key| file.modified_keys().contains(key) && !file.loaded_keys().contains(key))
        .cloned()
        .collect();
    for key in &new_keys {
        let Some(entry) = file.get_entry(key) else {
            continue;
        };
        let block = serialize_entry(entry, true);
        let position = current_keys.iter().position(|k| k == key);
        let anchor = position.and_then(|pos| {
            current_keys[pos + 1..]
                .iter()
                .find(|k| file.loaded_keys().contains(k))
                .cloned()
        });
        match anchor {
            Some(anchor_key) => {
                let seg_pos = segments
                    .iter()
                    .position(|s| matches!(s, Segment::Entry { key, .. } if *key == anchor_key));
                if let Some(mut seg_pos) = seg_pos {
                    // Slide before the anchor's attached comment lines so the
                    // comment stays attached to its own message.
                    while seg_pos > 0 {
                        match &segments[seg_pos - 1] {
                            Segment::Raw { start, end } => {
                                let raw_lines = &lines[*start..*end];
                                if raw_lines.iter().all(|l| l.starts_with('#')) {
                                    seg_pos -= 1;
                                } else {
                                    break;
                                }
                            }
                            _ => break,
                        }
                    }
                    insertions.entry(seg_pos).or_default().push(block);
                } else {
                    eof_blocks.push(block);
                }
            }
            None => eof_blocks.push(block),
        }
    }

    let modified = file.modified_keys();

    // Comment handling for modified entries. The surgical path normally
    // copies the original comment lines verbatim (serialize_entry strips
    // the AST comment), which is correct while the AST comment is the
    // loaded one. When it changed (three-way merge), replace the
    // attached raw comment lines with the AST comment instead — and let
    // verification (below) confirm the result. For a deleted entry whose
    // comment would otherwise merge into the next entry's comment, emit
    // a blank line so the orphaned comment stays a standalone comment.
    let mut comment_replacements: HashMap<usize, Vec<String>> = HashMap::new();
    let mut suppressed: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut detach_orphans: std::collections::HashSet<usize> = std::collections::HashSet::new();
    {
        let mut occurrence: HashMap<EntryKey, usize> = HashMap::new();
        for (index, segment) in segments.iter().enumerate() {
            let Segment::Entry { start, key, .. } = segment else {
                continue;
            };
            let occ = occurrence.entry(key.clone()).or_default();
            let occ_val = *occ;
            *occ += 1;
            if !modified.contains(key) {
                continue;
            }
            // Contiguous raw comment segments immediately above the entry.
            let mut comment_start = index;
            let mut cur_start = *start;
            while comment_start > 0 {
                match &segments[comment_start - 1] {
                    Segment::Raw { start: s, end: e }
                        if *e == cur_start && lines[*s..*e].iter().all(|l| l.starts_with('#')) =>
                    {
                        comment_start -= 1;
                        cur_start = *s;
                    }
                    _ => break,
                }
            }
            let has_comment = comment_start < index;
            match file.get_entry(key) {
                Some(entry) => {
                    let ast_comment = entry_comment(entry);
                    let loaded = file.loaded_comment_at(key, occ_val).unwrap_or(None);
                    if ast_comment != loaded {
                        let repl: Vec<String> = ast_comment
                            .as_deref()
                            .map(|c| {
                                c.lines()
                                    .map(|l| {
                                        if l.is_empty() {
                                            "#".to_string()
                                        } else {
                                            format!("# {l}")
                                        }
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let emit_at = if has_comment {
                            for j in comment_start..index {
                                suppressed.insert(j);
                            }
                            comment_start
                        } else {
                            index
                        };
                        comment_replacements
                            .entry(emit_at)
                            .or_default()
                            .extend(repl);
                    }
                }
                None => {
                    // Deleted entry: detach its orphaned comment from
                    // whatever follows when no blank line does it already.
                    let next_is_blank =
                        matches!(segments.get(index + 1), Some(Segment::Blank { .. }));
                    if has_comment && segments.get(index + 1).is_some() && !next_is_blank {
                        detach_orphans.insert(index);
                    }
                }
            }
        }
    }

    let mut out: Vec<String> = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        if let Some(blocks) = insertions.get(&index) {
            for block in blocks {
                out.extend(block.iter().cloned());
                // Separate the inserted entry from whatever follows.
                out.push(String::new());
            }
        }
        if let Some(repl) = comment_replacements.get(&index) {
            out.extend(repl.iter().cloned());
        }
        if suppressed.contains(&index) {
            continue;
        }
        match segment {
            Segment::Entry { start, end, key } => {
                if modified.contains(key) {
                    if let Some(entry) = file.get_entry(key) {
                        out.extend(serialize_entry(entry, false));
                    } else if detach_orphans.contains(&index) {
                        // Keep the deleted entry's comment standalone
                        // instead of letting it attach to the next entry.
                        out.push(String::new());
                    }
                    // Entry deleted: emit nothing (its comments stay).
                } else {
                    out.extend(lines[*start..*end].iter().cloned());
                }
            }
            Segment::Blank { start, end } | Segment::Raw { start, end } => {
                out.extend(lines[*start..*end].iter().cloned());
            }
        }
    }
    for block in &eof_blocks {
        if out.last().is_some_and(|l| !l.is_empty()) {
            out.push(String::new());
        }
        out.extend(block.iter().cloned());
    }

    let mut text = out.join(newline);
    if (ends_with_newline || !eof_blocks.is_empty()) && !text.is_empty() {
        text.push_str(newline);
    }
    verify(file, &text)?;
    Ok(text)
}

/// Re-parse `rendered` and require it to reproduce the working AST:
/// same entry keys in the same order, same per-part pattern text, same
/// junk contents, and no new parse errors compared with the original.
fn verify(file: &CatalogFile, rendered: &str) -> Result<(), RenderError> {
    let (resource, errors) = crate::catalog::model::parse_ftl(rendered);
    if errors.len() > file.parse_errors.len() {
        return Err(RenderError::VerificationFailed(format!(
            "{}: rendering introduced {} new parse error(s): {}",
            file.path.display(),
            errors.len() - file.parse_errors.len(),
            errors
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_default()
        )));
    }

    let rendered_keys: Vec<EntryKey> = resource.body.iter().filter_map(entry_key).collect();
    let expected_keys = file.entry_keys();
    if rendered_keys != expected_keys {
        return Err(RenderError::VerificationFailed(format!(
            "{}: entry order changed (expected {:?}, got {:?})",
            file.path.display(),
            expected_keys,
            rendered_keys
        )));
    }

    let rendered_entries: Vec<&ast::Entry<String>> = resource
        .body
        .iter()
        .filter(|e| entry_key(e).is_some())
        .collect();
    for (expected, actual) in file.entries().iter().zip(rendered_entries.iter()) {
        let expected_parts = entry_parts(expected.entry);
        let actual_parts = entry_parts(actual);
        if expected_parts.len() != actual_parts.len() {
            return Err(RenderError::VerificationFailed(format!(
                "{}: entry {} changed shape during rendering",
                file.path.display(),
                expected.key
            )));
        }
        for ((epart, epattern), (apart, apattern)) in expected_parts.iter().zip(actual_parts.iter())
        {
            if epart != apart || pattern_to_text(epattern) != pattern_to_text(apattern) {
                return Err(RenderError::VerificationFailed(format!(
                    "{}: entry {} part {} would change during rendering",
                    file.path.display(),
                    expected.key,
                    epart
                )));
            }
        }
    }

    let expected_junk: Vec<&str> = file
        .resource
        .body
        .iter()
        .filter_map(|e| match e {
            ast::Entry::Junk { content } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    let rendered_junk: Vec<&str> = resource
        .body
        .iter()
        .filter_map(|e| match e {
            ast::Entry::Junk { content } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    if expected_junk != rendered_junk {
        return Err(RenderError::VerificationFailed(format!(
            "{}: invalid sections of the file would be lost during rendering",
            file.path.display()
        )));
    }

    // Entry comments (content and attachment): without this, a changed
    // comment could silently vanish (merge) or a deleted entry's comment
    // could silently migrate onto the next entry.
    let expected_comments: Vec<Option<String>> = file
        .entries()
        .iter()
        .map(|e| entry_comment(e.entry))
        .collect();
    let rendered_comments: Vec<Option<String>> = resource
        .body
        .iter()
        .filter_map(|e| entry_key(e).map(|_| entry_comment(e)))
        .collect();
    if expected_comments != rendered_comments {
        return Err(RenderError::VerificationFailed(format!(
            "{}: entry comments would change during rendering",
            file.path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::model::{EntryKey, PatternPart};
    use std::path::PathBuf;

    fn parse(text: &str) -> CatalogFile {
        CatalogFile::parse_text(PathBuf::from("app.ftl"), PathBuf::from("app.ftl"), text)
    }

    fn set(file: &mut CatalogFile, source: &CatalogFile, id: &str, text: &str) {
        file.apply_pattern_texts(
            Some(source),
            &EntryKey::message(id),
            &[(PatternPart::Value, text.to_string())],
        )
        .unwrap();
    }

    #[test]
    fn edit_preserves_formatting_comments_and_junk() {
        let source = parse("hello = Hello\nbye = Bye\n");
        let text = "# Greeting\nhello=Hello\n\ng@rbage line\n\nbye = Bye\n";
        let mut file = parse(text);
        set(&mut file, &source, "hello", "Bonjour");
        let rendered = render_file(&file).unwrap();
        // Untouched formatting (`hello=Hello` spacing style lives only in
        // the replaced entry) and untouched lines survive byte-for-byte.
        assert!(rendered.contains("# Greeting\n"), "{rendered:?}");
        assert!(rendered.contains("g@rbage line\n"), "{rendered:?}");
        assert!(rendered.contains("bye = Bye\n"), "{rendered:?}");
        assert!(rendered.contains("hello = Bonjour"), "{rendered:?}");
        // Original parse error (junk) is still reported on re-parse.
        assert!(fluent_syntax::parser::parse(rendered).is_err());
    }

    #[test]
    fn untouched_entries_keep_exact_spacing() {
        let source = parse("a = A\nb = B\n");
        let mut file = parse("a=Uno\nb    =    Dos\n");
        set(&mut file, &source, "a", "One");
        let rendered = render_file(&file).unwrap();
        assert!(rendered.contains("b    =    Dos\n"), "{rendered:?}");
    }

    #[test]
    fn multiple_inserted_entries_keep_ast_order() {
        // Regression: insertions used to iterate the id-sorted modified
        // set, so appending "ok" then the "-brand-name" term rendered
        // them out of order and verification refused the save.
        let source = parse("hello = Hello\nok = OK\n-brand-name = Aurora\n");
        let mut file = parse("hello = Bonjour\n");
        set(&mut file, &source, "ok", "OK");
        file.apply_pattern_texts(
            Some(&source),
            &EntryKey::term("brand-name"),
            &[(PatternPart::Value, "Aurora".to_string())],
        )
        .unwrap();
        let rendered = render_file(&file).unwrap();
        let pos_ok = rendered.find("ok = OK").unwrap();
        let pos_term = rendered.find("-brand-name = Aurora").unwrap();
        assert!(pos_ok < pos_term, "{rendered:?}");
        assert_eq!(
            file.entry_keys(),
            crate::catalog::model::parse_ftl(&rendered)
                .0
                .body
                .iter()
                .filter_map(crate::catalog::model::entry_key)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn inserted_entry_lands_in_source_order_with_comment() {
        let source = parse("first = First\n# About second\nsecond = Second\nthird = Third\n");
        let mut file = parse("first = Premier\n# About third\nthird = Troisième\n");
        set(&mut file, &source, "second", "Deuxième");
        let rendered = render_file(&file).unwrap();
        let pos_second = rendered.find("second = Deuxième").unwrap();
        let pos_third_comment = rendered.find("# About third").unwrap();
        let pos_third = rendered.find("third = Troisième").unwrap();
        assert!(pos_second < pos_third_comment, "{rendered:?}");
        assert!(pos_third_comment < pos_third, "{rendered:?}");
        // The inserted entry carries the source comment; the following
        // entry keeps its own comment attached.
        assert!(
            rendered.contains("# About second\nsecond = Deuxième"),
            "{rendered:?}"
        );
    }

    #[test]
    fn clearing_entry_removes_it_but_keeps_comment_lines() {
        let source = parse("hello = Hello\nbye = Bye\n");
        let mut file = parse("# Keep me\nhello = Bonjour\n\nbye = Au revoir\n");
        set(&mut file, &source, "hello", "");
        let rendered = render_file(&file).unwrap();
        assert!(!rendered.contains("Bonjour"), "{rendered:?}");
        assert!(rendered.contains("# Keep me"), "{rendered:?}");
        assert!(rendered.contains("bye = Au revoir"), "{rendered:?}");
    }

    #[test]
    fn col0_select_variants_survive_segmentation() {
        let source = parse("items = { $count ->\n    [one] One\n   *[other] Many\n}\n");
        let text = "items = { $count ->\n[one] Un\n*[other] Plusieurs\n}\n";
        let mut file = parse(text);
        set(
            &mut file,
            &source,
            "items",
            "{ $count ->\n[one] Un article\n*[other] { $count } articles\n}",
        );
        let rendered = render_file(&file).unwrap();
        assert!(rendered.contains("[one] Un article"), "{rendered:?}");
    }

    #[test]
    fn new_file_serializes_from_ast() {
        let source = parse("# Headline comment\nhello = Hello { $name }\n");
        let file = CatalogFile::from_source(&source, PathBuf::from("fr/app.ftl"));
        let rendered = render_file(&file).unwrap();
        assert!(
            rendered.contains("# Headline comment\nhello = Hello { $name }"),
            "{rendered:?}"
        );
    }

    #[test]
    fn crlf_line_endings_are_preserved() {
        let source = parse("a = A\nb = B\n");
        let mut file = parse("a = Uno\r\nb = Dos\r\n");
        set(&mut file, &source, "a", "One");
        let rendered = render_file(&file).unwrap();
        assert!(rendered.contains("\r\n"), "{rendered:?}");
        assert!(rendered.contains("b = Dos"), "{rendered:?}");
    }

    #[test]
    fn resource_header_survives_surgical_edit_verbatim() {
        let source = parse("hello = Hello\n");
        let mut file = parse("#### Sample catalog header\n\nhello = Bonjour\n");
        set(&mut file, &source, "hello", "Salut");
        let rendered = render_file(&file).unwrap();
        assert!(
            rendered.starts_with("#### Sample catalog header\n"),
            "{rendered:?}"
        );
        assert!(rendered.contains("hello = Salut"), "{rendered:?}");
    }

    #[test]
    fn bom_is_preserved_and_saved_text_hashes_match_disk() {
        let source = parse("hello = Hello\nbye = Bye\n");
        let raw = "\u{feff}hello = Bonjour\nbye = Au revoir\n";
        let mut file = parse(raw);
        // The load-time hash covers the raw bytes (BOM included), which
        // is what save re-reads from disk — stripped hashing used to
        // make every BOM file a permanent false conflict.
        assert_eq!(file.on_disk_hash, Some(crate::catalog::hash_text(raw)));
        set(&mut file, &source, "hello", "Salut");
        let rendered = render_file(&file).unwrap();
        assert!(rendered.starts_with('\u{feff}'), "{rendered:?}");
        assert!(rendered.contains("hello = Salut"), "{rendered:?}");
    }

    #[test]
    fn mixed_line_endings_do_not_misalign() {
        let source = parse("a = A\nb = B\n");
        let mut file = parse("a = Uno\r\nb = Dos\n");
        set(&mut file, &source, "a", "One");
        let rendered = render_file(&file).unwrap();
        assert!(rendered.contains("a = One"), "{rendered:?}");
        assert!(rendered.contains("b = Dos"), "{rendered:?}");
    }

    #[test]
    fn deleted_entry_comment_is_not_reattached_to_next_entry() {
        let source = parse("hello = Hello\nbye = Bye\n");
        let mut file = parse("# Greeting\nhello = Bonjour\n# Farewell\nbye = Au revoir\n");
        set(&mut file, &source, "hello", "");
        let rendered = render_file(&file).unwrap();
        assert!(rendered.contains("# Greeting"), "{rendered:?}");
        let (resource, _) = crate::catalog::model::parse_ftl(&rendered);
        let bye = resource
            .body
            .iter()
            .find(|e| crate::catalog::model::entry_key(e) == Some(EntryKey::message("bye")))
            .unwrap();
        assert_eq!(
            crate::catalog::model::entry_comment(bye).as_deref(),
            Some("Farewell"),
            "{rendered:?}"
        );
    }

    #[test]
    fn changed_ast_comment_is_spliced_in() {
        let source = parse("hello = Hello\n");
        let mut file = parse("# Old comment\nhello = Bonjour\n");
        let key = EntryKey::message("hello");
        for entry in &mut file.resource.body {
            if let fluent_syntax::ast::Entry::Message(m) = entry {
                m.comment = Some(fluent_syntax::ast::Comment {
                    content: vec!["New comment".to_string()],
                });
            }
        }
        file.note_entry_comment_changed(&key);
        let rendered = render_file(&file).unwrap();
        assert!(rendered.contains("# New comment"), "{rendered:?}");
        assert!(!rendered.contains("# Old"), "{rendered:?}");
        let _ = source;
    }

    #[test]
    fn attribute_only_edit_roundtrips() {
        let source = parse("msg =\n    .title = Title\n");
        let mut file = parse("msg =\n    .title = Titre\n");
        file.apply_pattern_texts(
            Some(&source),
            &EntryKey::message("msg"),
            &[(
                PatternPart::Attribute("title".to_string()),
                "Title FR".to_string(),
            )],
        )
        .unwrap();
        let rendered = render_file(&file).unwrap();
        assert!(rendered.contains(".title = Title FR"), "{rendered:?}");
    }
}
