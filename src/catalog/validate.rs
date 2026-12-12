//! Validation of a target entry against its source entry.
//!
//! Checks, per pattern part (value and each attribute):
//!
//! * placeholders: variable, message/term-ref and function names in the
//!   source must all be present in the target, and the target must not
//!   invent new ones;
//! * select expressions: exactly one default variant, no duplicate keys,
//!   no empty variants, valid plural categories, a `*[other]` default for
//!   plural selects, and (as a warning) the plural categories the target
//!   locale is expected to have;
//! * structure: attributes present in the source must be present in the
//!   target;
//! * a warning when the translation is still identical to the source.
//!
//! Severity matters for status only through errors: a message with at
//! least one [`Severity::Error`] is invalid; warnings keep it complete.

use std::collections::{BTreeMap, BTreeSet};

use fluent_syntax::ast;

use crate::catalog::model::{
    AstEntry, AstPattern, PatternPart, entry_parts, pattern_is_empty, pattern_to_text,
    text_to_pattern,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct ValidationIssue {
    pub severity: Severity,
    pub message: String,
}

impl ValidationIssue {
    fn error(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            message: message.into(),
        }
    }
    fn warning(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            message: message.into(),
        }
    }
}

/// Missing = absent/cleared/still a source copy; Invalid = has errors;
/// Complete = present with no errors (warnings allowed).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MessageStatus {
    Missing,
    Invalid,
    Complete,
}

impl MessageStatus {
    pub fn is_missing(self) -> bool {
        matches!(self, MessageStatus::Missing)
    }
    pub fn is_invalid(self) -> bool {
        matches!(self, MessageStatus::Invalid)
    }
    pub fn is_complete(self) -> bool {
        matches!(self, MessageStatus::Complete)
    }
    pub fn label(self) -> &'static str {
        match self {
            MessageStatus::Missing => "Missing",
            MessageStatus::Invalid => "Invalid",
            MessageStatus::Complete => "Translated",
        }
    }
}

#[derive(Clone, Debug)]
pub struct EntryValidation {
    pub status: MessageStatus,
    pub issues: Vec<ValidationIssue>,
}

impl EntryValidation {
    pub fn has_errors(&self) -> bool {
        self.issues
            .iter()
            .any(|i| matches!(i.severity, Severity::Error))
    }
    pub fn has_warnings(&self) -> bool {
        self.issues
            .iter()
            .any(|i| matches!(i.severity, Severity::Warning))
    }
}

/// Placeholder and select information collected from one pattern.
#[derive(Default, Debug)]
pub struct PatternInfo {
    /// `$name` variable references.
    pub variables: BTreeSet<String>,
    /// `FUNC(...)` function names.
    pub functions: BTreeSet<String>,
    /// Message references such as `key` or `key.title`.
    pub message_refs: BTreeSet<String>,
    /// Term references such as `-brand`.
    pub term_refs: BTreeSet<String>,
    /// Occurrence counts per variable (set membership alone cannot
    /// tell a dropped second use from a renamed selector).
    pub variable_counts: BTreeMap<String, usize>,
    /// Occurrence counts per function call name.
    pub function_counts: BTreeMap<String, usize>,
    /// Occurrence counts per message reference.
    pub message_ref_counts: BTreeMap<String, usize>,
    /// Occurrence counts per term reference.
    pub term_ref_counts: BTreeMap<String, usize>,
    /// Variables used as a select selector (`$count` in `{ $count -> … }`).
    /// Their occurrence count legitimately varies with variant count
    /// (each variant may interpolate it), so they are compared as a set.
    pub selector_variables: BTreeSet<String>,
    /// Select expressions in traversal order (nested ones included).
    pub selects: Vec<SelectInfo>,
}

#[derive(Clone, Debug)]
pub struct SelectInfo {
    /// Selector rendered as source-like text, e.g. `$count`.
    pub selector: String,
    /// Variant keys in order (identifiers or number literals).
    pub keys: Vec<String>,
    /// Key of the default (`*` marked) variant, if any.
    pub default_key: Option<String>,
    pub default_count: usize,
    /// Variant keys whose pattern is empty.
    pub empty_variant_keys: Vec<String>,
}

const PLURAL_CATEGORIES: &[&str] = &["zero", "one", "two", "few", "many", "other"];

fn is_plural_category(key: &str) -> bool {
    PLURAL_CATEGORIES.contains(&key)
}

fn is_numeric_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
}

/// Plural categories (CLDR cardinal rules) a locale is expected to provide.
/// Returns `None` for locales without a built-in expectation, in which case
/// only the generic select rules are checked — no false warnings.
pub fn expected_plural_categories(locale: &str) -> Option<&'static [&'static str]> {
    let tag = locale.to_ascii_lowercase().replace('_', "-");
    let lang = tag.split('-').next().unwrap_or("");
    Some(match lang {
        "en" | "de" | "es" | "it" | "nl" | "sv" | "da" | "fi" | "et" | "el" | "eu" | "ca"
        | "gl" | "hu" | "ka" | "no" | "nb" | "nn" | "af" => &["one", "other"],
        "fr" | "pt" => &["one", "many", "other"],
        "ja" | "zh" | "ko" | "th" | "vi" | "id" | "ms" | "lo" | "km" | "my" | "tr" => &["other"],
        "ru" | "uk" | "be" | "hr" | "sr" | "bs" | "pl" | "cs" | "sk" | "lt" | "sq" => {
            &["one", "few", "many", "other"]
        }
        "sl" => &["one", "two", "few", "other"],
        "ar" => &["zero", "one", "two", "few", "many", "other"],
        "ga" => &["one", "two", "few", "many", "other"],
        "cy" => &["zero", "one", "two", "few", "many", "other"],
        "he" => &["one", "two", "many", "other"],
        "lv" => &["zero", "one", "many", "other"],
        "ro" => &["one", "few", "other"],
        "mk" => &["one", "many", "other"],
        _ => return None,
    })
}

fn render_inline(expr: &ast::InlineExpression<String>) -> String {
    match expr {
        ast::InlineExpression::VariableReference { id } => format!("${}", id.name),
        ast::InlineExpression::StringLiteral { value } => format!("\"{value}\""),
        ast::InlineExpression::NumberLiteral { value } => value.clone(),
        ast::InlineExpression::FunctionReference { id, .. } => format!("{}()", id.name),
        ast::InlineExpression::MessageReference { id, attribute } => match attribute {
            Some(attr) => format!("{}.{attr_name}", id.name, attr_name = attr.name),
            None => id.name.clone(),
        },
        ast::InlineExpression::TermReference { id, attribute, .. } => match attribute {
            Some(attr) => format!("-{}.{attr_name}", id.name, attr_name = attr.name),
            None => format!("-{}", id.name),
        },
        ast::InlineExpression::Placeable { .. } => "{ … }".to_string(),
    }
}

fn collect_inline(expr: &ast::InlineExpression<String>, info: &mut PatternInfo) {
    match expr {
        ast::InlineExpression::VariableReference { id } => {
            let name = format!("${}", id.name);
            *info.variable_counts.entry(name.clone()).or_default() += 1;
            info.variables.insert(name);
        }
        ast::InlineExpression::FunctionReference { id, arguments } => {
            *info.function_counts.entry(id.name.clone()).or_default() += 1;
            info.functions.insert(id.name.clone());
            for arg in &arguments.positional {
                collect_inline(arg, info);
            }
            for arg in &arguments.named {
                collect_inline(&arg.value, info);
            }
        }
        ast::InlineExpression::MessageReference { id, attribute } => {
            let rendered = match attribute {
                Some(attr) => format!("{}.{attr_name}", id.name, attr_name = attr.name),
                None => id.name.clone(),
            };
            *info.message_ref_counts.entry(rendered.clone()).or_default() += 1;
            info.message_refs.insert(rendered);
        }
        ast::InlineExpression::TermReference {
            id,
            attribute,
            arguments,
        } => {
            for args in arguments.iter() {
                for arg in &args.positional {
                    collect_inline(arg, info);
                }
                for arg in &args.named {
                    collect_inline(&arg.value, info);
                }
            }
            let rendered = match attribute {
                Some(attr) => format!("-{}.{attr_name}", id.name, attr_name = attr.name),
                None => format!("-{}", id.name),
            };
            *info.term_ref_counts.entry(rendered.clone()).or_default() += 1;
            info.term_refs.insert(rendered);
        }
        ast::InlineExpression::StringLiteral { .. }
        | ast::InlineExpression::NumberLiteral { .. } => {}
        ast::InlineExpression::Placeable { expression } => collect_expression(expression, info),
    }
}

fn collect_pattern(pattern: &AstPattern, info: &mut PatternInfo) {
    for element in &pattern.elements {
        if let ast::PatternElement::Placeable { expression } = element {
            collect_expression(expression, info);
        }
    }
}

fn collect_expression(expression: &ast::Expression<String>, info: &mut PatternInfo) {
    match expression {
        ast::Expression::Inline(inline) => collect_inline(inline, info),
        ast::Expression::Select { selector, variants } => {
            let mut keys = Vec::new();
            let mut default_key = None;
            let mut default_count = 0;
            let mut empty_variant_keys = Vec::new();
            for variant in variants {
                let key = match &variant.key {
                    ast::VariantKey::Identifier { name } => name.clone(),
                    ast::VariantKey::NumberLiteral { value } => value.clone(),
                };
                if pattern_is_empty(&variant.value) {
                    empty_variant_keys.push(key.clone());
                }
                keys.push(key.clone());
                if variant.default {
                    default_count += 1;
                    default_key = Some(key);
                }
            }
            info.selects.push(SelectInfo {
                selector: render_inline(selector),
                keys,
                default_key,
                default_count,
                empty_variant_keys,
            });
            if let ast::InlineExpression::VariableReference { id } = selector {
                info.selector_variables.insert(format!("${}", id.name));
            }
            collect_inline(selector, info);
            for variant in variants {
                collect_pattern(&variant.value, info);
            }
        }
    }
}

pub fn analyze_pattern(pattern: &AstPattern) -> PatternInfo {
    let mut info = PatternInfo::default();
    collect_pattern(pattern, &mut info);
    info
}

/// Standalone rules every select expression must satisfy, regardless of source.
fn validate_select_standalone(select: &SelectInfo, label: &str, issues: &mut Vec<ValidationIssue>) {
    if select.default_count == 0 {
        issues.push(ValidationIssue::error(format!(
            "{label}select expression has no default variant (mark one with *[key])"
        )));
    } else if select.default_count > 1 {
        issues.push(ValidationIssue::error(format!(
            "{label}select expression has {} default variants, expected exactly one",
            select.default_count
        )));
    }
    let mut seen = BTreeSet::new();
    for key in &select.keys {
        if !seen.insert(key.clone()) {
            issues.push(ValidationIssue::error(format!(
                "{label}duplicate select variant [{key}]"
            )));
        }
    }
    for key in &select.empty_variant_keys {
        issues.push(ValidationIssue::error(format!(
            "{label}select variant [{key}] is empty"
        )));
    }
    let pluralish = select.keys.iter().any(|k| is_plural_category(k));
    if pluralish {
        for key in &select.keys {
            if !is_plural_category(key) && !is_numeric_key(key) {
                issues.push(ValidationIssue::error(format!(
                    "{label}unknown plural category [{key}] (expected one of {})",
                    PLURAL_CATEGORIES.join(", ")
                )));
            }
        }
        if select.default_count == 1 && select.default_key.as_deref() != Some("other") {
            issues.push(ValidationIssue::error(format!(
                "{label}the default plural variant must be *[other]"
            )));
        }
    }
}

fn label_prefix(part: &PatternPart) -> String {
    match part {
        PatternPart::Value => String::new(),
        PatternPart::Attribute(name) => format!(".{name}: "),
    }
}

/// Compare occurrence counts of one placeholder kind between source and
/// target, reporting missing, unexpected, and count-changed uses.
fn compare_occurrence_counts(
    label: &str,
    kind: &str,
    display: &dyn Fn(&str) -> String,
    src: &BTreeMap<String, usize>,
    tgt: &BTreeMap<String, usize>,
    skip_count_mismatch: &BTreeSet<String>,
    issues: &mut Vec<ValidationIssue>,
) {
    let names: BTreeSet<&String> = src.keys().chain(tgt.keys()).collect();
    for name in names {
        let sc = src.get(name).copied().unwrap_or(0);
        let tc = tgt.get(name).copied().unwrap_or(0);
        if sc == tc {
            continue;
        }
        // Selector variables repeat legitimately per variant; only
        // presence/absence is meaningful for them (handled below).
        if sc > 0 && tc > 0 && skip_count_mismatch.contains(name.as_str()) {
            continue;
        }
        if sc > 0 && tc == 0 {
            issues.push(ValidationIssue::error(format!(
                "{label}missing {kind} {{ {} }}",
                display(name)
            )));
        } else if tc > 0 && sc == 0 {
            issues.push(ValidationIssue::error(format!(
                "{label}unexpected {kind} {{ {} }} not present in the source",
                display(name)
            )));
        } else {
            issues.push(ValidationIssue::error(format!(
                "{label}{kind} {{ {} }} appears {sc} times in the source but {tc} times in the translation",
                display(name)
            )));
        }
    }
}

/// Compare one target pattern against its source pattern.
fn validate_pattern_pair(
    part: &PatternPart,
    source: &AstPattern,
    target: &AstPattern,
    target_locale: &str,
    suppress_identical_warning: bool,
    issues: &mut Vec<ValidationIssue>,
) {
    let label = label_prefix(part);
    let src = analyze_pattern(source);
    let tgt = analyze_pattern(target);

    // Pair select expressions by traversal order (source selects are the
    // reference). A selector rename is reported once, here, instead of as
    // a missing+unexpected variable pair below; renamed pairs are tracked
    // per-occurrence so a rename in one select cannot mask a genuinely
    // dropped use of the same variable elsewhere.
    let mut renamed_pairs: Vec<(String, String)> = Vec::new();
    if src.selects.len() != tgt.selects.len() {
        issues.push(ValidationIssue::error(format!(
            "{label}select expression count differs from the source (source: {}, translation: {})",
            src.selects.len(),
            tgt.selects.len()
        )));
    }
    for (src_sel, tgt_sel) in src.selects.iter().zip(tgt.selects.iter()) {
        if src_sel.selector != tgt_sel.selector {
            issues.push(ValidationIssue::error(format!(
                "{label}select selector changed from {} to {} by the translation",
                src_sel.selector, tgt_sel.selector
            )));
            if src_sel.selector.starts_with('$') && tgt_sel.selector.starts_with('$') {
                renamed_pairs.push((src_sel.selector.clone(), tgt_sel.selector.clone()));
            }
        }
        let source_pluralish = src_sel.keys.iter().any(|k| is_plural_category(k));
        let target_pluralish = tgt_sel.keys.iter().any(|k| is_plural_category(k));
        // Every source variant key must survive in the translation — a
        // renamed/dropped key silently falls back to the default variant
        // at runtime. Sole exception: a plural category the target
        // locale's CLDR rules never produce (e.g. [one] in Japanese).
        for key in &src_sel.keys {
            if tgt_sel.keys.contains(key) {
                continue;
            }
            let locale_never_produces = source_pluralish
                && target_pluralish
                && is_plural_category(key)
                && expected_plural_categories(target_locale)
                    .is_some_and(|cats| !cats.contains(&key.as_str()));
            if !locale_never_produces {
                issues.push(ValidationIssue::error(format!(
                    "{label}missing select variant [{key}] from the source"
                )));
            }
        }
        if source_pluralish
            && target_pluralish
            && let Some(expected) = expected_plural_categories(target_locale)
        {
            let missing: Vec<&str> = expected
                .iter()
                .copied()
                .filter(|cat| !tgt_sel.keys.iter().any(|k| k == cat))
                .collect();
            if !missing.is_empty() {
                let rendered: Vec<String> = missing.iter().map(|c| format!("[{c}]")).collect();
                issues.push(ValidationIssue::warning(format!(
                    "{label}missing plural variant{} for locale {target_locale} (expected: {})",
                    if missing.len() == 1 {
                        String::new()
                    } else {
                        "s".to_string()
                    },
                    rendered.join(", ")
                )));
            }
        }
    }
    for select in &tgt.selects {
        validate_select_standalone(select, &label, issues);
    }

    // Occurrence-count comparison (not just set membership): a variable
    // used twice in the source and once in the translation is missing a
    // use, even though the set difference is empty. Selector renames are
    // discounted per renamed select, on both sides.
    let mut variable_counts_src = src.variable_counts.clone();
    let mut variable_counts_tgt = tgt.variable_counts.clone();
    for (s, t) in &renamed_pairs {
        if let Some(c) = variable_counts_src.get_mut(s) {
            *c = c.saturating_sub(1);
        }
        if let Some(c) = variable_counts_tgt.get_mut(t) {
            *c = c.saturating_sub(1);
        }
    }
    let mut selector_vars = src.selector_variables.clone();
    selector_vars.extend(tgt.selector_variables.iter().cloned());
    compare_occurrence_counts(
        &label,
        "placeholder",
        &|n| n.to_string(),
        &variable_counts_src,
        &variable_counts_tgt,
        &selector_vars,
        issues,
    );
    compare_occurrence_counts(
        &label,
        "function call",
        &|n| format!("{n}(…)"),
        &src.function_counts,
        &tgt.function_counts,
        &BTreeSet::new(),
        issues,
    );
    compare_occurrence_counts(
        &label,
        "message reference",
        &|n| n.to_string(),
        &src.message_ref_counts,
        &tgt.message_ref_counts,
        &BTreeSet::new(),
        issues,
    );
    compare_occurrence_counts(
        &label,
        "term reference",
        &|n| n.to_string(),
        &src.term_ref_counts,
        &tgt.term_ref_counts,
        &BTreeSet::new(),
        issues,
    );

    if !suppress_identical_warning
        && !pattern_is_empty(target)
        && pattern_to_text(source) == pattern_to_text(target)
    {
        issues.push(ValidationIssue::warning(format!(
            "{label}identical to the source text — check whether this string needs translation"
        )));
    }
}

/// Validate editable target `text` for one part against the source pattern.
/// Used by the UI for live feedback on drafts that may not parse yet.
pub fn validate_pattern_text(
    part: &PatternPart,
    source: Option<&AstPattern>,
    text: &str,
    target_locale: &str,
    target_is_source: bool,
    is_term: bool,
) -> Vec<ValidationIssue> {
    let label = label_prefix(part);
    let parsed = match text_to_pattern(text) {
        Ok(pattern) => pattern,
        Err(message) => {
            return vec![ValidationIssue::error(format!(
                "{label}invalid Fluent syntax: {message}"
            ))];
        }
    };
    let mut issues = Vec::new();
    if pattern_is_empty(&parsed) {
        if source.is_some() {
            issues.push(ValidationIssue::warning(format!(
                "{label}no translation yet"
            )));
        }
        return issues;
    }
    match source {
        Some(source_pattern) => validate_pattern_pair(
            part,
            source_pattern,
            &parsed,
            target_locale,
            target_is_source || is_term,
            &mut issues,
        ),
        None => {
            let info = analyze_pattern(&parsed);
            for select in &info.selects {
                validate_select_standalone(select, &label, &mut issues);
            }
        }
    }
    issues
}

/// Validate a whole target entry against its source entry.
///
/// * `source`: the source entry, if this message exists in the source.
/// * `target`: the target entry, if translated (empty-but-present counts
///   as missing, as does absence).
/// * `copied_parts`: parts still holding an untranslated copy of the source.
/// * `target_locale` / `target_is_source`: locale code of the target and
///   whether the target *is* the source locale.
pub fn validate_entry(
    source: Option<&AstEntry>,
    target: Option<&AstEntry>,
    copied_parts: &[PatternPart],
    target_locale: &str,
    target_is_source: bool,
) -> EntryValidation {
    let Some(target_entry) = target else {
        return EntryValidation {
            status: MessageStatus::Missing,
            issues: Vec::new(),
        };
    };

    let target_parts = entry_parts(target_entry);
    let target_nonempty: Vec<&PatternPart> = target_parts
        .iter()
        .filter(|(_, p)| !pattern_is_empty(p))
        .map(|(part, _)| part)
        .collect();
    if target_nonempty.is_empty() {
        return EntryValidation {
            status: MessageStatus::Missing,
            issues: Vec::new(),
        };
    }

    let is_term = matches!(target_entry, ast::Entry::Term(_));
    let all_copied = !copied_parts.is_empty()
        && target_nonempty
            .iter()
            .all(|part| copied_parts.contains(part));

    let mut issues: Vec<ValidationIssue> = Vec::new();
    for part in copied_parts {
        issues.push(ValidationIssue::warning(format!(
            "{}: copied from the source catalog and not yet translated",
            part.label()
        )));
    }

    match source {
        None => {
            if !is_term {
                issues.push(ValidationIssue::warning(
                    "This message does not exist in the source catalog.",
                ));
            }
            // Target-only entries get no source comparison, but their
            // selects must still satisfy the standalone rules.
            for (part, pattern) in &target_parts {
                let info = analyze_pattern(pattern);
                for select in &info.selects {
                    validate_select_standalone(select, &label_prefix(part), &mut issues);
                }
            }
        }
        Some(source_entry) => {
            let source_parts = entry_parts(source_entry);
            for (part, source_pattern) in &source_parts {
                let target_pattern = target_parts
                    .iter()
                    .find(|(p, _)| p == part)
                    .map(|(_, pattern)| *pattern);
                match target_pattern {
                    None => {
                        issues.push(ValidationIssue::error(match part {
                            PatternPart::Value => "Missing value.".to_string(),
                            PatternPart::Attribute(name) => {
                                format!("Missing attribute .{name}.")
                            }
                        }));
                    }
                    Some(target_pattern) if pattern_is_empty(target_pattern) => {
                        issues.push(ValidationIssue::error(match part {
                            PatternPart::Value => "Value is empty.".to_string(),
                            PatternPart::Attribute(name) => {
                                format!("Attribute .{name} is empty.")
                            }
                        }));
                    }
                    Some(target_pattern) => {
                        if copied_parts.contains(part) {
                            continue;
                        }
                        validate_pattern_pair(
                            part,
                            source_pattern,
                            target_pattern,
                            target_locale,
                            target_is_source || is_term,
                            &mut issues,
                        );
                    }
                }
            }
            // Attributes the source does not have.
            for (part, pattern) in &target_parts {
                if !source_parts.iter().any(|(p, _)| p == part) {
                    issues.push(ValidationIssue::warning(format!(
                        "Extra attribute {} not present in the source.",
                        part.label()
                    )));
                    let info = analyze_pattern(pattern);
                    for select in &info.selects {
                        validate_select_standalone(select, &label_prefix(part), &mut issues);
                    }
                }
            }
        }
    }

    let status = if all_copied && !target_is_source {
        MessageStatus::Missing
    } else if issues.iter().any(|i| matches!(i.severity, Severity::Error)) {
        MessageStatus::Invalid
    } else {
        MessageStatus::Complete
    };
    EntryValidation { status, issues }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::model::CatalogFile;
    use std::path::PathBuf;

    fn entry(text: &str, id: &str) -> AstEntry {
        let file =
            CatalogFile::parse_text(PathBuf::from("app.ftl"), PathBuf::from("app.ftl"), text);
        file.get_entry(&crate::catalog::model::EntryKey::message(id))
            .cloned()
            .expect("entry exists")
    }

    #[test]
    fn welsh_categories_table_is_well_formed() {
        // Guards the CLDR table against accidental slice tricks.
        let cy = expected_plural_categories("cy").expect("cy known");
        assert!(cy.contains(&"other"));
        assert!(
            expected_plural_categories("en-US")
                .unwrap()
                .contains(&"one")
        );
        assert!(expected_plural_categories("zh").unwrap() == ["other"]);
        assert!(expected_plural_categories("xx").is_none());
    }

    #[test]
    fn renamed_select_variant_key_is_invalid() {
        let src = entry(
            "greet = { $gender ->\n    [male] He\n   *[female] She\n}\n",
            "greet",
        );
        let tgt = entry(
            "greet = { $gender ->\n    [male] She\n   *[neutral] She\n}\n",
            "greet",
        );
        let v = validate_entry(Some(&src), Some(&tgt), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Invalid, "{:?}", v.issues);
        assert!(
            v.issues
                .iter()
                .any(|i| i.message.contains("missing select variant [female]")),
            "{:?}",
            v.issues
        );
    }

    #[test]
    fn plural_category_never_produced_by_locale_may_be_dropped() {
        // Japanese CLDR cardinals only ever select "other"; dropping the
        // English [one] variant is legitimate there.
        let src = entry(
            "items = { $count ->\n    [one] One item\n   *[other] { $count } items\n}\n",
            "items",
        );
        let tgt = entry(
            "items = { $count ->\n   *[other] { $count } items-ja\n}\n",
            "items",
        );
        let v = validate_entry(Some(&src), Some(&tgt), &[], "ja", false);
        assert_eq!(v.status, MessageStatus::Complete, "{:?}", v.issues);
    }

    #[test]
    fn dropped_second_placeholder_occurrence_is_invalid() {
        let src = entry("pair = { $name } and { $name }\n", "pair");
        let tgt = entry("pair = { $name } seulement\n", "pair");
        let v = validate_entry(Some(&src), Some(&tgt), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Invalid, "{:?}", v.issues);
        assert!(
            v.issues
                .iter()
                .any(|i| i.message.contains("appears 2 times")),
            "{:?}",
            v.issues
        );
    }

    #[test]
    fn selector_rename_does_not_mask_dropped_variable() {
        // $count is renamed in the selector AND dropped from a variant:
        // the per-occurrence accounting must still catch the drop.
        let src = entry(
            "items = { $count ->\n    [one] { $count } item\n   *[other] { $count } items\n}\n",
            "items",
        );
        let tgt = entry(
            "items = { $n ->\n    [one] Un article\n   *[other] { $count } articles\n}\n",
            "items",
        );
        let v = validate_entry(Some(&src), Some(&tgt), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Invalid, "{:?}", v.issues);
    }

    #[test]
    fn target_only_entry_selects_are_validated_standalone() {
        let tgt = entry(
            "extra = { $count ->\n    [one] Un\n    [tow] Deux\n   *[other] Plusieurs\n}\n",
            "extra",
        );
        let v = validate_entry(None, Some(&tgt), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Invalid, "{:?}", v.issues);
    }

    #[test]
    fn valid_translation_is_complete() {
        let src = entry("welcome = Welcome, { $name }!\n", "welcome");
        let tgt = entry("welcome = Bienvenue, { $name } !\n", "welcome");
        let v = validate_entry(Some(&src), Some(&tgt), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Complete, "{:?}", v.issues);
    }

    #[test]
    fn missing_placeholder_is_invalid() {
        let src = entry("welcome = Welcome, { $name }!\n", "welcome");
        let tgt = entry("welcome = Bienvenue !\n", "welcome");
        let v = validate_entry(Some(&src), Some(&tgt), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Invalid);
        assert!(v.issues.iter().any(|i| i.message.contains("$name")));
    }

    #[test]
    fn extra_placeholder_is_invalid() {
        let src = entry("welcome = Welcome!\n", "welcome");
        let tgt = entry("welcome = Bienvenue { $name } !\n", "welcome");
        let v = validate_entry(Some(&src), Some(&tgt), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Invalid);
    }

    #[test]
    fn missing_entry_is_missing_without_issues() {
        let v = validate_entry(None, None, &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Missing);
        assert!(v.issues.is_empty());
    }

    #[test]
    fn plural_select_needs_other_default() {
        // The parser itself rejects a select without any default, so build
        // the invalid shape by clearing the default flag on a parsed entry.
        let src = "items = { $count ->\n    [one] One item\n   *[other] { $count } items\n}\n";
        let source = entry(src, "items");
        let mut tgt = entry(
            "items = { $count ->\n    [one] Un article\n   *[other] { $count } articles\n}\n",
            "items",
        );
        if let ast::Entry::Message(m) = &mut tgt
            && let Some(ast::Pattern { elements }) = &mut m.value
        {
            for el in elements.iter_mut() {
                if let ast::PatternElement::Placeable {
                    expression: ast::Expression::Select { variants, .. },
                } = el
                {
                    for variant in variants.iter_mut() {
                        variant.default = false;
                    }
                }
            }
        }
        let v = validate_entry(Some(&source), Some(&tgt), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Invalid);
        assert!(v.issues.iter().any(|i| i.message.contains("default")));
    }

    #[test]
    fn unknown_plural_category_is_error() {
        let src = "items = { $count ->\n    [one] One\n   *[other] Many\n}\n";
        let tgt = "items = { $count ->\n    [one] Un\n    [tow] Deux\n   *[other] Beaucoup\n}\n";
        let v = validate_entry(
            Some(&entry(src, "items")),
            Some(&entry(tgt, "items")),
            &[],
            "fr",
            false,
        );
        assert_eq!(v.status, MessageStatus::Invalid);
        assert!(v.issues.iter().any(|i| i.message.contains("[tow]")));
    }

    #[test]
    fn russian_missing_plural_categories_warns() {
        let src = "items = { $count ->\n    [one] One item\n   *[other] { $count } items\n}\n";
        let tgt =
            "items = { $count ->\n    [one] Один элемент\n   *[other] { $count } элементов\n}\n";
        let v = validate_entry(
            Some(&entry(src, "items")),
            Some(&entry(tgt, "items")),
            &[],
            "ru",
            false,
        );
        assert_eq!(v.status, MessageStatus::Complete);
        assert!(v.issues.iter().any(|i| i.message.contains("[few]")));
    }

    #[test]
    fn complete_russian_plurals_pass() {
        let src = "items = { $count ->\n    [one] One item\n   *[other] { $count } items\n}\n";
        let tgt = "items = { $count ->\n    [one] Один элемент\n    [few] { $count } элемента\n    [many] { $count } элементов\n   *[other] { $count } элемента\n}\n";
        let v = validate_entry(
            Some(&entry(src, "items")),
            Some(&entry(tgt, "items")),
            &[],
            "ru",
            false,
        );
        assert!(!v.has_errors(), "{:?}", v.issues);
    }

    #[test]
    fn missing_attribute_is_invalid() {
        let src = "msg =\n    .title = Title\n    .label = Label\n";
        let tgt = "msg =\n    .title = Titre\n";
        let v = validate_entry(
            Some(&entry(src, "msg")),
            Some(&entry(tgt, "msg")),
            &[],
            "fr",
            false,
        );
        assert_eq!(v.status, MessageStatus::Invalid);
        assert!(v.issues.iter().any(|i| i.message.contains(".label")));
    }

    #[test]
    fn identical_to_source_warns_but_completes() {
        let src = entry("ok = OK\n", "ok");
        let tgt = entry("ok = OK\n", "ok");
        let v = validate_entry(Some(&src), Some(&tgt), &[], "de", false);
        assert_eq!(v.status, MessageStatus::Complete);
        assert!(v.has_warnings());
    }

    #[test]
    fn identical_term_does_not_warn() {
        let src_file = CatalogFile::parse_text(
            PathBuf::from("app.ftl"),
            PathBuf::from("app.ftl"),
            "-brand-name = Aurora\n",
        );
        let key = crate::catalog::model::EntryKey::term("brand-name");
        let src = src_file.get_entry(&key).unwrap();
        let v = validate_entry(Some(src), Some(src), &[], "fr", false);
        assert_eq!(v.status, MessageStatus::Complete);
        assert!(v.issues.is_empty(), "{:?}", v.issues);
    }

    #[test]
    fn copied_parts_report_missing() {
        let src = entry("ok = OK\n", "ok");
        let tgt = entry("ok = OK\n", "ok");
        let v = validate_entry(Some(&src), Some(&tgt), &[PatternPart::Value], "de", false);
        assert_eq!(v.status, MessageStatus::Missing);
    }

    #[test]
    fn draft_syntax_error_is_reported() {
        let src = text_to_pattern("Hello { $name }").unwrap();
        let issues = validate_pattern_text(
            &PatternPart::Value,
            Some(&src),
            "{ $name ",
            "fr",
            false,
            false,
        );
        assert_eq!(issues.len(), 1);
        assert!(matches!(issues[0].severity, Severity::Error));
    }

    #[test]
    fn selector_rename_reported_once() {
        let src = text_to_pattern("{ $count ->\n[one] One\n*[other] Many\n}").unwrap();
        let tgt = text_to_pattern("{ $n ->\n[one] Un\n*[other] Plusieurs\n}").unwrap();
        let mut issues = Vec::new();
        validate_pattern_pair(&PatternPart::Value, &src, &tgt, "fr", false, &mut issues);
        let selector_issues = issues
            .iter()
            .filter(|i| i.message.contains("selector changed"))
            .count();
        assert_eq!(selector_issues, 1, "{issues:?}");
        // No duplicate missing/unexpected-variable complaints for the rename
        // (the single selector-changed message legitimately names both).
        assert!(
            !issues
                .iter()
                .any(|i| i.message.contains("missing placeholder"))
        );
        assert!(
            !issues
                .iter()
                .any(|i| i.message.contains("unexpected placeholder"))
        );
    }
}
